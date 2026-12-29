//! Shared observability: declare instruments here, not in each application.
//! The host calls `init` once and keeps its guard alive while handling requests.
#![forbid(unsafe_code)]

mod attributes;
mod catalog;
mod privacy;
pub use attributes::{AttributeValue, Attributes};
pub use catalog::{
    Counter, Gauge, GaugeDef, Histogram, MetricDef, MetricKind, ModelDims, ModelTier, QueueKind,
    SpanDef, TraceDef, metrics, spans, traces,
};

#[cfg(feature = "runtime")]
mod runtime;
#[cfg(feature = "runtime")]
pub use runtime::*;
