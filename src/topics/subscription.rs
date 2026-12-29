use super::{Record, catalog::valid_path};
use anyhow::{Result, ensure};
use std::{
    ops::Not,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};

/// Handoff only. Do not block here: buffering, I/O, retry and sampling belong to the subscriber.
pub trait Subscriber: Send + Sync + 'static {
    fn accept(&self, record: Arc<Record>);
    /// Notification after the final publisher handle is gone, not an acknowledgement.
    fn shutdown(&self) {}
}

impl<F: Fn(Arc<Record>) + Send + Sync + 'static> Subscriber for F {
    fn accept(&self, record: Arc<Record>) {
        self(record);
    }
}

/// Record predicates are evaluated only after a topic match, in short-circuit order.
#[must_use]
pub struct Filter(Box<dyn Fn(&Record) -> bool + Send + Sync>);

impl Filter {
    pub fn new(predicate: impl Fn(&Record) -> bool + Send + Sync + 'static) -> Self {
        Self(Box::new(predicate))
    }
    pub fn all() -> Self {
        Self::new(|_| true)
    }
    pub fn and(self, other: Self) -> Self {
        Self::new(move |r| self.matches(r) && other.matches(r))
    }
    pub fn or(self, other: Self) -> Self {
        Self::new(move |r| self.matches(r) || other.matches(r))
    }
    pub fn matches(&self, record: &Record) -> bool {
        (self.0)(record)
    }
}

impl Not for Filter {
    type Output = Self;
    fn not(self) -> Self {
        Self::new(move |r| !self.matches(r))
    }
}

pub(super) struct Subscription {
    pattern: String,
    filter: Filter,
    subscriber: Box<dyn Subscriber>,
}

impl Subscription {
    pub(super) fn new(pattern: &str, filter: Filter, subscriber: impl Subscriber) -> Result<Self> {
        let prefix = pattern.strip_suffix(".*").unwrap_or(pattern);
        ensure!(
            pattern == "*"
                || pattern == "logs"
                || (matches!(prefix.split('.').next(), Some("spans" | "metrics"))
                    && valid_path(prefix)
                    && pattern.contains('.')),
            "expected *, logs, spans.<path> or metrics.<path> (optional trailing .*): {pattern}"
        );
        Ok(Self {
            pattern: pattern.to_owned(),
            filter,
            subscriber: Box::new(subscriber),
        })
    }

    pub(super) fn publish(&self, record: &Arc<Record>) {
        let matches = match self.pattern.strip_suffix('*') {
            Some(prefix) => record.topic.starts_with(prefix),
            None => record.topic == self.pattern,
        };
        if matches {
            // No registry lock, no retries. A host predicate or subscriber panic must not
            // prevent the remaining handoffs, including during a span's Drop.
            let _ = catch_unwind(AssertUnwindSafe(|| {
                if self.filter.matches(record) {
                    self.subscriber.accept(record.clone());
                }
            }));
        }
    }

    pub(super) fn shutdown(&self) {
        let _ = catch_unwind(AssertUnwindSafe(|| self.subscriber.shutdown()));
    }
}
