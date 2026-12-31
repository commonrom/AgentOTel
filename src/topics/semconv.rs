//! Opt-in OpenTelemetry attributes for application-owned subscribers.
//! No export, registration, context propagation or mutation of the shared record.
//!
//! ```
//! use agent_otel::topics::{Builder, Filter, Record, semconv::{self, SessionSource}};
//! use std::sync::Arc;
//! let mut builder = Builder::new("demo");
//! builder.subscribe("*", Filter::all(), |r: Arc<Record>| {
//!     let resource = semconv::resource_attributes(&r.resource);
//!     let attributes = semconv::record_attributes(&r, SessionSource::LocalJourney);
//!     // Encode r.context IDs in the native log/span fields, not as dimensions.
//! })?;
//! # Ok::<(), anyhow::Error>(())
//! ```
use super::{AttributeValue, Record, Resource, Signal};
use opentelemetry::{KeyValue, Value};

/// The business application's explicit conversation identifier, not a session UUID.
pub const CONVERSATION_ID: &str = "conversation_id";
const GEN_AI_CONVERSATION_ID: &str = "gen_ai.conversation.id";

/// Select this per subscriber, not from the span kind or the service name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionSource {
    /// A client where one local runtime represents one user visit.
    LocalJourney,
    /// E.g. a shared service: its runtime does not identify the calling user.
    Omit,
}

/// For OTLP Resource attributes only. Can be cached per local resource.
pub fn resource_attributes(resource: &Resource) -> Vec<KeyValue> {
    vec![
        KeyValue::new("service.name", resource.service_name.clone()),
        KeyValue::new(
            "service.instance.id",
            resource.service_instance_id.to_string(),
        ),
    ]
}

/// Map one record without touching the source. Session and conversation IDs are
/// for logs and spans only. A nonblank canonical conversation ID takes priority.
/// This helper does not redact values; producers must do that before publication.
pub fn record_attributes(record: &Record, session: SessionSource) -> Vec<KeyValue> {
    let mut attrs = Vec::with_capacity(record.attributes.len() + 1);
    for (key, value) in &record.attributes {
        // Only the runtime supplies the resource identity. Emit each reserved key
        // at most once and never let a generic attribute override the session policy.
        match key.as_str() {
            "service.name"
            | "service.instance.id"
            | "journey.id"
            | "journey_id"
            | "session.id"
            | CONVERSATION_ID
            | GEN_AI_CONVERSATION_ID => continue,
            _ => {}
        }
        let value = match value {
            AttributeValue::Text(s) => Value::String(s.clone().into()),
            AttributeValue::Int(i) => Value::I64(*i),
            AttributeValue::Float(f) => Value::F64(*f),
            AttributeValue::Bool(b) => Value::Bool(*b),
        };
        attrs.push(KeyValue::new(key.clone(), value));
    }
    if matches!(record.signal, Signal::Metric { .. }) {
        return attrs;
    }
    if session == SessionSource::LocalJourney {
        attrs.push(KeyValue::new(
            "session.id",
            record.resource.journey_id.to_string(),
        ));
    }
    for key in [GEN_AI_CONVERSATION_ID, CONVERSATION_ID] {
        if let Some(AttributeValue::Text(id)) = record.attributes.get(key)
            && !id.trim().is_empty()
        {
            attrs.push(KeyValue::new(GEN_AI_CONVERSATION_ID, id.clone()));
            break;
        }
    }
    attrs
}
