//! No platform names, file formats or wire protocols in the dispatch path.
use anyhow::{Result, ensure};
use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicUsize, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crate::runtime::{Attributes, Level, MetricDef, Operation, Record, Signal, SpanDef, TraceDef};

/// The exact read-only view used by subscriptions. No serialization or I/O.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item<'a> {
    Log { level: Level, message: &'a str },
    Metric(MetricDef),
    Trace(TraceDef),
    Span(SpanDef),
}

impl<'a> From<&'a Signal> for Item<'a> {
    fn from(signal: &'a Signal) -> Self {
        match signal {
            Signal::Log { level, message, .. } => Self::Log {
                level: *level,
                message,
            },
            Signal::Metric { metric, .. } => Self::Metric(*metric),
            Signal::Span {
                operation: Operation::Root(root),
                ..
            } => Self::Trace(*root),
            Signal::Span {
                operation: Operation::Child(child),
                ..
            } => Self::Span(*child),
        }
    }
}

#[cfg(test)]
mod tests;

// Read once at registration. Matching runs before the record goes to a worker.
pub(super) type Subscription = Box<dyn Fn(Item<'_>, &Attributes) -> bool + Send + Sync>;

/// The dispatcher invokes `deliver` only for records accepted by this subscription.
/// A write failure must return an error, not stop another adapter or change its data.
pub(super) trait Adapter: Send + 'static {
    fn subscription(&self) -> Subscription;
    fn deliver(&mut self, record: &Record) -> Result<()>;
}

/// Live, non-blocking counters. A dropped record was never accepted by this worker.
#[derive(Clone, Debug)]
pub struct AdapterStats {
    pub id: &'static str,
    pub dropped: usize,
    pub delivered: usize,
    pub failed: usize,
}

#[derive(Default)]
struct Progress {
    delivered: AtomicUsize,
    failed: AtomicUsize,
    closing: OnceLock<Instant>,
}

struct Route {
    id: &'static str,
    subscription: Subscription,
    queue: SyncSender<Arc<Record>>,
    rejected: AtomicUsize,
    progress: Arc<Progress>,
    worker: JoinHandle<Result<usize>>,
}

pub(super) struct Dispatcher {
    pub(super) journey_id: String,
    routes: Vec<Route>,
}

impl Default for Dispatcher {
    fn default() -> Self {
        Self {
            journey_id: uuid::Uuid::new_v4().to_string(),
            routes: Vec::new(),
        }
    }
}

impl Dispatcher {
    pub(super) fn register(&mut self, id: &'static str, mut adapter: impl Adapter) -> Result<()> {
        ensure!(
            !self.routes.iter().any(|r| r.id == id),
            "duplicate output: {id}"
        );
        let subscription = adapter.subscription();
        let (queue, rx) = sync_channel::<Arc<Record>>(128);
        let progress = Arc::new(Progress::default());
        let stats = progress.clone();
        let worker = thread::Builder::new().name(id.into()).spawn(move || {
            let mut first_error = None;
            for record in rx {
                if stats
                    .closing
                    .get()
                    .is_some_and(|t| t.elapsed() > Duration::from_secs(3))
                {
                    anyhow::bail!("shutdown drain deadline exceeded");
                }
                // An individual write failure must not prevent draining this or other routes.
                match adapter.deliver(&record) {
                    Ok(()) => {
                        stats.delivered.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(e) => {
                        stats.failed.fetch_add(1, Ordering::Relaxed);
                        first_error.get_or_insert(e);
                    }
                }
            }
            first_error.map_or(Ok(stats.delivered.load(Ordering::Relaxed)), Err)
        })?;
        self.routes.push(Route {
            id,
            subscription,
            queue,
            rejected: AtomicUsize::new(0),
            progress,
            worker,
        });
        Ok(())
    }

    pub(super) fn diagnostics(&self) -> Vec<AdapterStats> {
        self.routes
            .iter()
            .map(|r| AdapterStats {
                id: r.id,
                dropped: r.rejected.load(Ordering::Relaxed),
                delivered: r.progress.delivered.load(Ordering::Relaxed),
                failed: r.progress.failed.load(Ordering::Relaxed),
            })
            .collect()
    }

    fn matches<'a>(
        &'a self,
        item: Item<'a>,
        attrs: &'a Attributes,
    ) -> impl Iterator<Item = &'a Route> {
        self.routes
            .iter()
            .filter(move |r| (r.subscription)(item, attrs))
    }
    fn enrich(&self, item: Item<'_>, attrs: &mut Attributes) {
        if !matches!(item, Item::Metric(_)) {
            attrs.insert("journey_id", self.journey_id.clone());
        }
    }
    pub(super) fn preview(&self, item: Item<'_>, attrs: &Attributes) -> Vec<&'static str> {
        let mut attrs = attrs.clone();
        self.enrich(item, &mut attrs);
        self.matches(item, &attrs).map(|r| r.id).collect()
    }

    /// Non-exclusive fan-out. A full or closed queue does not stop the other routes.
    pub(super) fn publish(&self, mut record: Record) {
        if self.routes.is_empty() {
            return;
        }
        self.enrich(Item::from(&record.signal), &mut record.attributes);
        let record = Arc::new(record);
        for route in self.matches(Item::from(&record.signal), &record.attributes) {
            if route.queue.try_send(record.clone()).is_err() {
                route.rejected.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Drain all workers before reporting any errors. No automatic retries.
    pub(super) fn finish(self) -> Result<Vec<(&'static str, usize)>> {
        for route in &self.routes {
            let _ = route.progress.closing.set(Instant::now());
        }
        let mut results = Vec::new();
        let mut errors = Vec::new();
        for Route {
            id,
            queue,
            rejected,
            worker,
            ..
        } in self.routes
        {
            drop(queue);
            let rejected = rejected.into_inner();
            if rejected > 0 {
                errors.push(format!("{id}: {rejected} records not queued"));
            }
            match worker.join() {
                Ok(Ok(count)) => results.push((id, count)),
                Ok(Err(e)) => errors.push(format!("{id}: {e:#}")),
                Err(_) => errors.push(format!("{id}: worker panicked")),
            }
        }
        ensure!(errors.is_empty(), "{}", errors.join("; "));
        Ok(results)
    }
}
