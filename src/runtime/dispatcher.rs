//! No platform names, file formats or wire protocols in the dispatch path.
use anyhow::{Result, ensure};
use std::{
    sync::{
        Arc, OnceLock,
        atomic::AtomicUsize,
        mpsc::{Receiver, SyncSender, sync_channel},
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

use super::Delivery;
use std::sync::atomic::Ordering::Relaxed;

/// Deliver a homogeneous batch. Return the number accepted; partial acceptance
/// is final. A non-batching adapter always gets exactly one record.
pub(super) trait Adapter: Send + 'static {
    const BATCHED: bool = false;
    fn subscription(&self) -> Subscription;
    fn deliver(&mut self, batch: &[Arc<Record>], control: &Control) -> Result<usize>;
}

/// Best-effort concurrent counters. `pending` includes in-flight deliveries.
#[derive(Clone, Debug)]
pub struct AdapterStats {
    pub id: &'static str,
    pub dropped: usize,
    pub delivered: usize,
    pub failed: usize,
    pub pending: usize,
    pub batches: usize,
    pub attempts: usize,
    pub retries: usize,
}

#[derive(Default)]
pub(super) struct Control {
    pub(super) limits: Delivery,
    deadline: OnceLock<Instant>,
    delivered: AtomicUsize,
    failed: AtomicUsize,
    dropped: AtomicUsize,
    queued: AtomicUsize,
    batches: AtomicUsize,
    attempts: AtomicUsize,
    retries: AtomicUsize,
}
impl Control {
    fn remaining(&self) -> Result<Duration> {
        let remaining = self.deadline.get().map_or(Duration::MAX, |at| {
            at.saturating_duration_since(Instant::now())
        });
        ensure!(!remaining.is_zero(), "shutdown drain deadline exceeded");
        Ok(remaining)
    }
    #[cfg(feature = "otlp")]
    pub(super) fn before_request(&self, at: Instant, retry: bool) -> Result<Duration> {
        loop {
            let wait = at.saturating_duration_since(Instant::now());
            let remaining = self.remaining()?;
            ensure!(wait < remaining, "retry or rate limit exceeds drain budget");
            if wait.is_zero() {
                self.attempts.fetch_add(1, Relaxed);
                if retry {
                    self.retries.fetch_add(1, Relaxed);
                }
                return Ok(remaining.min(Duration::from_millis(self.limits.request_timeout_ms)));
            }
            thread::sleep(wait.min(Duration::from_millis(10)));
        }
    }
    fn snapshot(&self, id: &'static str) -> AdapterStats {
        let delivered = self.delivered.load(Relaxed);
        let failed = self.failed.load(Relaxed);
        AdapterStats {
            id,
            delivered,
            failed,
            dropped: self.dropped.load(Relaxed),
            pending: self.queued.load(Relaxed).saturating_sub(delivered + failed),
            batches: self.batches.load(Relaxed),
            attempts: self.attempts.load(Relaxed),
            retries: self.retries.load(Relaxed),
        }
    }
}

fn run(
    mut adapter: impl Adapter,
    rx: Receiver<Arc<Record>>,
    control: Arc<Control>,
    batched: bool,
) -> Result<usize> {
    let limits = control.limits;
    let size = if batched { limits.batch_size } else { 1 };
    let mut batch = Vec::with_capacity(size);
    let mut first_error = None;
    while let Ok(first) = rx.recv() {
        batch.clear();
        batch.push(first);
        let until = Instant::now() + Duration::from_millis(limits.batch_wait_ms);
        while batch.len() < size {
            let wait = until.saturating_duration_since(Instant::now());
            let Ok(next) = rx.recv_timeout(wait) else {
                break;
            };
            batch.push(next);
        }
        // Never mix signal paths. Keep order within each route and each signal.
        for chunk in batch
            .chunk_by(|a, b| std::mem::discriminant(&a.signal) == std::mem::discriminant(&b.signal))
        {
            control.remaining()?;
            control.batches.fetch_add(1, Relaxed);
            let accepted = match adapter.deliver(chunk, &control) {
                Ok(n) if n == chunk.len() => n,
                Ok(n) => {
                    first_error.get_or_insert_with(|| anyhow::anyhow!("receiver rejected records"));
                    n.min(chunk.len())
                }
                Err(err) => {
                    first_error.get_or_insert(err);
                    0
                }
            };
            control.delivered.fetch_add(accepted, Relaxed);
            control.failed.fetch_add(chunk.len() - accepted, Relaxed);
        }
        batch.clear();
    }
    if let Some(err) = first_error {
        return Err(err);
    }
    Ok(control.delivered.load(Relaxed))
}

struct Route {
    id: &'static str,
    subscription: Subscription,
    queue: SyncSender<Arc<Record>>,
    control: Arc<Control>,
    worker: JoinHandle<Result<usize>>,
}

pub(super) struct Dispatcher {
    pub(super) journey_id: String,
    limits: Delivery,
    routes: Vec<Route>,
}
impl Default for Dispatcher {
    fn default() -> Self {
        Self::with_limits(Delivery::default())
    }
}
impl Dispatcher {
    pub(super) fn with_limits(limits: Delivery) -> Self {
        Self {
            journey_id: uuid::Uuid::new_v4().to_string(),
            limits,
            routes: Vec::new(),
        }
    }
    pub(super) fn register<A: Adapter>(&mut self, id: &'static str, adapter: A) -> Result<()> {
        self.register_bounded(id, adapter, self.limits.queue_capacity)
    }
    pub(super) fn register_bounded<A: Adapter>(
        &mut self,
        id: &'static str,
        adapter: A,
        capacity: usize,
    ) -> Result<()> {
        ensure!((1..=65536).contains(&capacity), "invalid queue capacity");
        ensure!(
            !self.routes.iter().any(|r| r.id == id),
            "duplicate output: {id}"
        );
        let subscription = adapter.subscription();
        let (queue, rx) = sync_channel(capacity);
        let control = Arc::new(Control {
            limits: self.limits,
            ..Default::default()
        });
        let state = control.clone();
        let worker = thread::Builder::new()
            .name(id.into())
            .spawn(move || run(adapter, rx, state, A::BATCHED))?;
        self.routes.push(Route {
            id,
            subscription,
            queue,
            control,
            worker,
        });
        Ok(())
    }
    pub(super) fn diagnostics(&self) -> Vec<AdapterStats> {
        self.routes
            .iter()
            .map(|r| r.control.snapshot(r.id))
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
            attrs.insert_reserved("journey_id", self.journey_id.clone());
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
                route.control.dropped.fetch_add(1, Relaxed);
            } else {
                route.control.queued.fetch_add(1, Relaxed);
            }
        }
    }

    /// Signal every worker before waiting; one offline receiver cannot hold another open.
    pub(super) fn finish(self) -> Result<Vec<(&'static str, usize)>> {
        let until = Instant::now() + Duration::from_millis(self.limits.shutdown_timeout_ms);
        let workers: Vec<_> = self
            .routes
            .into_iter()
            .map(|route| {
                let _ = route.control.deadline.set(until);
                drop(route.queue);
                (route.id, route.control, route.worker)
            })
            .collect();
        let mut results = Vec::new();
        let mut errors = Vec::new();
        for (id, control, worker) in workers {
            let dropped = control.dropped.load(Relaxed);
            if dropped > 0 {
                errors.push(format!("{id}: {dropped} records not queued"));
            }
            while !worker.is_finished() && Instant::now() < until {
                thread::sleep(Duration::from_millis(1));
            }
            if !worker.is_finished() {
                errors.push(format!(
                    "{id}: shutdown deadline exceeded ({} pending)",
                    control.snapshot(id).pending
                ));
                continue;
            }
            match worker.join() {
                Ok(Ok(n)) => results.push((id, n)),
                Ok(Err(err)) => errors.push(format!(
                    "{id}: {err:#} ({} failed)",
                    control.failed.load(Relaxed)
                )),
                Err(_) => errors.push(format!("{id}: worker panicked")),
            }
        }
        ensure!(errors.is_empty(), "{}", errors.join("; "));
        Ok(results)
    }
}
