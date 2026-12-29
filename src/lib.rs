//! Shared observability. The optional `topics` API uses application declarations.
//! The following examples describe the default, adapter-based API.
//! The host calls `init` once and keeps its guard alive while handling requests.
//!
//! # Signal boundaries
//!
//! - `metrics`, `traces` and `spans` contain the available declarations, even
//!   in catalog-only builds. Logs do not require a declaration.
//! - `runtime` adds the host, guards, typed instruments, request context and
//!   propagation. `local` and `otlp` add independent output adapters.
//! - With `directives`, compose `ObservationGuard::log_layer` into an existing
//!   tracing subscriber. The library never replaces that subscriber.
//!
//! # One turn, no I/O
//!
//! ```
//! # #[cfg(feature="runtime")] {
//! use agent_otel::{init, InitOptions, metrics, spans, traces};
//! let host = init(InitOptions::builder().service_name("demo").without_env().build()).unwrap();
//! let root = host.trace.start_in_session(traces::AGENT_TURN, "example");
//! let operation = root.start_span(spans::MODEL_CALL);
//! operation.in_scope(|| {
//!     let _timer = host.metric.start_timer(metrics::MODEL_DURATION);
//!     host.log.info("running");
//!     host.metric.counter(metrics::MODEL_REQUESTS, 1);
//! });
//! operation.end();
//! root.end();
//! assert_eq!(host.metric.snapshot().len(), 2);
//! host.shutdown().unwrap();
//! # }
//! ```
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

#[cfg(any(feature = "runtime", feature = "topics"))]
mod identity;
#[cfg(any(feature = "runtime", feature = "topics"))]
mod level;
#[cfg(any(feature = "runtime", feature = "topics"))]
pub use level::LogEntry;
#[cfg(any(feature = "runtime", feature = "topics"))]
mod process;
#[cfg(feature = "topics")]
pub mod topics;
