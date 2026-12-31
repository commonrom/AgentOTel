//! Opt-in explicit instrumentation. No ambient span, built-in subscriber or queue.
//! Use `default-features = false, features = ["topics"]` for a transport-free build.
//! Applications must redact sensitive data **before** calling this API.
//!
//! ```
//! use agent_otel::topics::{Builder, Filter, Record, SpanDef, TraceDef};
//! use std::sync::Arc;
//! const RUN: TraceDef = TraceDef::new("demo.run");
//! const STEP: SpanDef = SpanDef::new("demo.step");
//! let mut builder = Builder::new("demo");
//! builder.register(RUN)?;
//! builder.register(STEP)?;
//! builder.subscribe("logs", Filter::all(), |r: Arc<Record>| println!("{:?}", r.signal))?;
//! let otel = builder.init()?;
//! let root = otel.new(RUN)?;
//! root.log.attr("items", 3).info("ready");
//! let step = root.start(STEP)?;
//! step.end();
//! root.end();
//! # Ok::<(), anyhow::Error>(())
//! ```
mod catalog;
pub mod semconv;
mod signals;
mod span;
mod subscription;

pub use crate::{AttributeValue, MetricDef, MetricKind, level::Level};
pub use catalog::{Catalog, Counter, Declaration, Gauge, Histogram, SpanDef, TraceDef};
pub use opentelemetry::trace::{SpanContext, SpanId, SpanKind};
pub use signals::{Logger, Measurement, MetricEntry, Metrics, Record, Signal};
pub use span::{Context, Contexts, Propagation, Span, SpanBuilder};
pub use subscription::{Filter, Subscriber};

use crate::process;
use anyhow::{Result, ensure};
use std::{collections::BTreeMap, sync::Arc};
use subscription::Subscription;
use uuid::Uuid;

/// No implicit attribute inheritance or framework-specific redaction rules.
pub type Attributes = BTreeMap<String, AttributeValue>;

#[derive(Debug)]
pub struct Resource {
    pub service_name: String,
    /// `service.instance.id`: this local runtime instance.
    pub service_instance_id: Uuid,
    /// Local journey, currently one per instance. Only client subscribers should
    /// map this to `session.id` on logs and spans; see [`semconv`].
    pub journey_id: Uuid,
}

/// The only mutable registration surface. `init` consumes it.
pub struct Builder {
    service_name: String,
    catalog: Catalog,
    subscriptions: Vec<Subscription>,
}

impl Builder {
    pub fn new(service_name: impl Into<String>) -> Self {
        Self {
            service_name: service_name.into(),
            catalog: Catalog::default(),
            subscriptions: Vec::new(),
        }
    }

    pub fn register(&mut self, def: impl Into<Declaration>) -> Result<()> {
        self.catalog.register(def.into())
    }

    /// Each registration is independent. Use one combined filter for one handoff.
    pub fn subscribe(
        &mut self,
        topic: &str,
        filter: Filter,
        subscriber: impl Subscriber,
    ) -> Result<()> {
        self.subscriptions
            .push(Subscription::new(topic, filter, subscriber)?);
        Ok(())
    }

    pub fn init(self) -> Result<AgentOTel> {
        ensure!(
            !self.service_name.trim().is_empty()
                && !self.service_name.chars().any(char::is_control),
            "invalid service.name"
        );
        let instance_id = Uuid::new_v4();
        let resource = Arc::new(Resource {
            service_name: self.service_name,
            service_instance_id: instance_id,
            journey_id: instance_id,
        });
        let mut registry = process::lock();
        #[cfg(feature = "runtime")]
        ensure!(
            registry.legacy.upgrade().is_none(),
            "adapter runtime already initialized"
        );
        ensure!(!registry.topics, "topics runtime already initialized");
        registry.topics = true;
        drop(registry);
        let publisher = Arc::new(Publisher {
            resource,
            catalog: self.catalog,
            subscriptions: self.subscriptions,
        });
        let (log, metric) = signals::handles(&publisher, None);
        Ok(AgentOTel {
            log,
            metric,
            context: Contexts(publisher.clone()),
            publisher,
        })
    }
}

struct Publisher {
    resource: Arc<Resource>,
    catalog: Catalog,
    subscriptions: Vec<Subscription>,
}

impl Drop for Publisher {
    fn drop(&mut self) {
        for subscription in &self.subscriptions {
            subscription.shutdown();
        }
        process::lock().topics = false;
    }
}

/// Share this handle rather than initializing another runtime. Dropping the last
/// handle (including a context) notifies subscribers. Records hold no runtime lease.
pub struct AgentOTel {
    pub log: Logger,
    pub metric: Metrics,
    pub context: Contexts,
    publisher: Arc<Publisher>,
}

impl AgentOTel {
    pub fn catalog(&self) -> &Catalog {
        &self.publisher.catalog
    }
    pub fn resource(&self) -> &Resource {
        &self.publisher.resource
    }

    /// Start a fresh trace by creating its only parentless span. The returned
    /// span owns the root operation, not the lifetime of the whole trace.
    /// To continue a remote trace use [`Contexts::init`] and [`Context::start`].
    /// ```compile_fail
    /// # use agent_otel::topics::{AgentOTel, SpanDef};
    /// # fn wrong(otel: &AgentOTel) {
    /// otel.new(SpanDef::new("demo.step"));
    /// # }
    /// ```
    #[allow(clippy::new_ret_no_self, clippy::wrong_self_convention)]
    pub fn new(&self, trace: TraceDef) -> Result<Span> {
        Span::root(self.publisher.clone(), trace)
    }
}
