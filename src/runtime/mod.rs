//! Backend-neutral record model and host API.
// Runtime-only SDK builds have no sink to read the records.
#![cfg_attr(not(any(feature = "local", feature = "otlp")), allow(dead_code))]
#[cfg(any(feature = "local", feature = "otlp"))]
mod adapters;
#[cfg(feature = "directives")]
mod bridge;
mod delivery;
mod dispatcher;
#[cfg(feature = "directives")]
pub use bridge::LogLayer;
pub use delivery::Delivery;
mod lifecycle;
mod log;
mod metric;
mod propagation;
pub use propagation::{RequestContext, RequestContextStore};
mod span;

#[cfg(any(feature = "otlp", test))]
use crate::metrics;
use crate::{AttributeValue, Attributes, MetricDef, SpanDef, TraceDef};
use anyhow::Result;
use dispatcher::Dispatcher;
pub use dispatcher::{AdapterStats, Item};
pub use lifecycle::{InitOptions, InitOptionsBuilder, ObservationGuard, global, init};
pub use log::{Level, Logger};
pub use metric::{DURATION_BOUNDS_MS, Distribution, MetricValue, Metrics, Snapshot, Timer};
use opentelemetry::trace::{SpanContext, SpanId, SpanKind};
pub use span::{ActiveSpan, SpanStatus, Tracer, headers};
use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(feature = "otlp"), allow(dead_code))]
enum Operation {
    Root(TraceDef),
    Child(SpanDef),
}

impl Operation {
    #[cfg(any(feature = "otlp", test))]
    fn name(self) -> &'static str {
        match self {
            Self::Root(t) => t.name(),
            Self::Child(s) => s.name(),
        }
    }
}

#[derive(Debug)]
#[cfg_attr(not(feature = "otlp"), allow(dead_code))]
enum Signal {
    Log {
        level: Level,
        message: String,
        context: Option<SpanContext>,
    },
    Metric {
        metric: MetricDef,
        value: MetricValue,
        start_ns: u64,
    },
    Span {
        operation: Operation,
        links: Vec<SpanContext>,
        status: SpanStatus,
        context: SpanContext,
        parent_id: Option<SpanId>,
        kind: SpanKind,
        duration_ns: u64,
    },
}

#[derive(Debug)]
struct Record {
    time_ns: u64,
    signal: Signal,
    attributes: Attributes,
}

fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64
}

/// One facade for all producers in this process. Obtain a lease via [`init`] or [`global`].
pub struct AgentOTel {
    pub metric: Metrics,
    pub log: Logger,
    pub trace: Tracer,
    service_name: String,
    instance_id: String,
    dispatcher: Arc<Dispatcher>,
}

impl AgentOTel {
    fn new(service_name: String, instance_id: String, dispatcher: Dispatcher) -> Self {
        let dispatcher = Arc::new(dispatcher);
        Self {
            metric: Metrics::new(dispatcher.clone()),
            log: Logger::new(dispatcher.clone(), None),
            trace: Tracer {
                dispatcher: dispatcher.clone(),
            },
            service_name,
            instance_id,
            dispatcher,
        }
    }

    pub fn service_name(&self) -> &str {
        &self.service_name
    }
    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }
    pub fn journey_id(&self) -> &str {
        &self.dispatcher.journey_id
    }
    /// Match an example against installed subscriptions without creating or queuing a record.
    /// A match expresses interest, not a guarantee of delivery when a queue is full.
    pub fn subscribers_for(&self, item: Item<'_>, attributes: &Attributes) -> Vec<&'static str> {
        self.dispatcher.preview(item, attributes)
    }
    pub fn diagnostics(&self) -> Vec<AdapterStats> {
        self.dispatcher.diagnostics()
    }

    fn finish(self) -> Result<Vec<(&'static str, usize)>> {
        drop((self.metric, self.log, self.trace));
        Arc::try_unwrap(self.dispatcher)
            .map_err(|_| anyhow::anyhow!("signal handles still in use"))?
            .finish()
    }
}

fn setting(name: &str) -> Result<Option<String>> {
    match std::env::var(name) {
        Ok(s) if s.trim().is_empty() => Ok(None),
        Ok(s) => Ok(Some(s)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(_) => anyhow::bail!("{name} must be valid Unicode"),
    }
}
