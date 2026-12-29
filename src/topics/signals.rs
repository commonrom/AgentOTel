use super::{
    AttributeValue, Attributes, Context, Counter, Declaration, Gauge, Histogram, Level, MetricDef,
    Publisher, Resource, SpanContext, SpanDef, SpanId, TraceDef,
};
use crate::{LogEntry, level::LogTarget};
use anyhow::{Result, ensure};
use std::{
    sync::Arc,
    time::{Duration, SystemTime},
};

/// One producer observation, not an instruction about an exporter's temporality.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Measurement {
    Counter(u64),
    Gauge(f64),
    Histogram(f64),
}

#[derive(Debug)]
pub enum Signal {
    Log {
        level: Level,
        message: String,
    },
    Metric {
        definition: MetricDef,
        value: Measurement,
    },
    Span {
        definition: SpanDef,
        parent_id: Option<SpanId>,
        duration: Duration,
    },
}

/// Shared immutable event. `time` is the start time for spans and observation time otherwise.
#[derive(Debug)]
pub struct Record {
    pub resource: Arc<Resource>,
    pub topic: String,
    pub time: SystemTime,
    /// Local root declaration if known, not a trace identity. W3C only carries
    /// the IDs in `context`, not the upstream application's declaration.
    pub trace: Option<TraceDef>,
    pub context: Option<SpanContext>,
    pub attributes: Attributes,
    pub signal: Signal,
}

impl Publisher {
    pub(super) fn publish(
        &self,
        context: Option<&Context>,
        time: SystemTime,
        attributes: Attributes,
        signal: Signal,
    ) {
        let topic = match &signal {
            Signal::Log { .. } => "logs".to_owned(),
            Signal::Span { definition, .. } => format!("spans.{}", definition.name),
            Signal::Metric { definition, .. } => format!("metrics.{}", definition.name()),
        };
        let record = Arc::new(Record {
            resource: self.resource.clone(),
            topic,
            time,
            trace: context.and_then(|ctx| ctx.trace.clone()),
            context: context.map(|ctx| ctx.identity().clone()),
            attributes,
            signal,
        });
        for subscription in &self.subscriptions {
            subscription.publish(&record);
        }
    }
}

struct Source {
    publisher: Arc<Publisher>,
    context: Option<Context>,
}

impl Source {
    fn publish(&self, attrs: Attributes, signal: Signal) {
        self.publisher
            .publish(self.context.as_ref(), SystemTime::now(), attrs, signal);
    }
}

/// Both handles refer to the same explicit identity, never to an ambient span.
pub(super) fn handles(publisher: &Arc<Publisher>, context: Option<&Context>) -> (Logger, Metrics) {
    let source = Arc::new(Source {
        publisher: publisher.clone(),
        context: context.cloned(),
    });
    (Logger(source.clone()), Metrics(source))
}

pub struct Logger(Arc<Source>);

impl Logger {
    fn entry(&self) -> LogEntry<'_, Attributes> {
        LogEntry {
            logger: self,
            attrs: Attributes::new(),
        }
    }
    pub fn attr(&self, key: &str, value: impl Into<AttributeValue>) -> LogEntry<'_, Attributes> {
        self.entry().attr(key, value)
    }
    pub fn debug(&self, message: impl Into<String>) {
        self.entry().debug(message);
    }
    pub fn info(&self, message: impl Into<String>) {
        self.entry().info(message);
    }
    pub fn warn(&self, message: impl Into<String>) {
        self.entry().warn(message);
    }
    pub fn error(&self, message: impl Into<String>) {
        self.entry().error(message);
    }
}

impl LogEntry<'_, Attributes> {
    pub fn attr(mut self, key: &str, value: impl Into<AttributeValue>) -> Self {
        self.attrs.insert(key.to_owned(), value.into());
        self
    }
}

impl LogTarget<Attributes> for Logger {
    fn emit(&self, level: Level, message: String, attrs: Attributes) {
        self.0.publish(attrs, Signal::Log { level, message });
    }
}

pub struct Metrics(Arc<Source>);

impl Metrics {
    fn entry(&self) -> MetricEntry<'_> {
        MetricEntry {
            source: &self.0,
            attrs: Attributes::new(),
        }
    }
    pub fn attr(&self, key: &str, value: impl Into<AttributeValue>) -> MetricEntry<'_> {
        self.entry().attr(key, value)
    }
    pub fn counter(&self, counter: Counter, increment: u64) -> Result<()> {
        self.entry().counter(counter, increment)
    }
    pub fn gauge(&self, gauge: Gauge, value: f64) -> Result<()> {
        self.entry().gauge(gauge, value)
    }
    pub fn histogram(&self, histogram: Histogram, value: f64) -> Result<()> {
        self.entry().histogram(histogram, value)
    }
}

#[must_use = "finish the measurement with counter, gauge or histogram"]
pub struct MetricEntry<'a> {
    source: &'a Source,
    attrs: Attributes,
}

impl MetricEntry<'_> {
    pub fn attr(mut self, key: &str, value: impl Into<AttributeValue>) -> Self {
        self.attrs.insert(key.to_owned(), value.into());
        self
    }
    pub fn counter(self, counter: Counter, increment: u64) -> Result<()> {
        self.record(counter.0, Measurement::Counter(increment))
    }
    pub fn gauge(self, gauge: Gauge, value: f64) -> Result<()> {
        ensure!(value.is_finite(), "non-finite gauge");
        self.record(gauge.0, Measurement::Gauge(value))
    }
    pub fn histogram(self, histogram: Histogram, value: f64) -> Result<()> {
        ensure!(value.is_finite(), "non-finite histogram");
        self.record(histogram.0, Measurement::Histogram(value))
    }
    fn record(self, definition: MetricDef, value: Measurement) -> Result<()> {
        self.source
            .publisher
            .catalog
            .check(Declaration::Metric(definition))?;
        for (key, v) in &self.attrs {
            ensure!(
                definition.dimension_keys().contains(&key.as_str()),
                "undeclared dimension: {key}"
            );
            ensure!(
                !matches!(v, AttributeValue::Float(f) if !f.is_finite()),
                "non-finite dimension: {key}"
            );
        }
        self.source
            .publish(self.attrs, Signal::Metric { definition, value });
        Ok(())
    }
}
