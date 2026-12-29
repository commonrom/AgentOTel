//! A synchronous projection hook for hosts with an existing on-disk schema.
//! Trusted local code only: these are raw fields, *before* redaction or I/O.
use serde_json::{Map, Value};
use tracing::{
    Event, Metadata, Subscriber,
    field::{Field, Visit},
};
use tracing_log::NormalizeEvent;
use tracing_subscriber::{Layer, layer::Context};

#[derive(Default)]
pub struct CapturedEvent {
    pub message: String,
    pub fields: Map<String, Value>,
}

struct Capture<F>(F);

/// Capture once on the emitting thread. Compose with `Layer::with_filter` to
/// avoid formatting events outside the host's subscription. Callbacks must not
/// perform blocking I/O, log recursively or send unfiltered data off the host.
pub fn capture_layer<S, F>(handler: F) -> impl Layer<S>
where
    S: Subscriber,
    F: Fn(&Metadata<'_>, CapturedEvent) + Send + Sync + 'static,
{
    Capture(handler)
}

impl<S, F> Layer<S> for Capture<F>
where
    S: Subscriber,
    F: Fn(&Metadata<'_>, CapturedEvent) + Send + Sync + 'static,
{
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let mut data = CapturedEvent::default();
        event.record(&mut data);
        if let Some(meta) = event.normalized_metadata() {
            (self.0)(&meta, data);
        } else {
            (self.0)(event.metadata(), data);
        }
    }
}

macro_rules! numbers {
    ($($method:ident : $kind:ty),+) => {$(
        fn $method(&mut self, field: &Field, number: $kind) {
            self.fields.insert(field.name().to_owned(), Value::from(number));
        }
    )+};
}

impl Visit for CapturedEvent {
    numbers!(record_i64:i64, record_u64:u64, record_f64:f64, record_bool:bool);
    fn record_str(&mut self, field: &Field, text: &str) {
        if field.name() == "message" {
            self.message = text.to_owned();
        } else {
            self.fields
                .insert(field.name().to_owned(), Value::from(text));
        }
    }
    fn record_error(&mut self, field: &Field, error: &(dyn std::error::Error + 'static)) {
        self.record_str(field, &error.to_string());
    }
    fn record_debug(&mut self, field: &Field, item: &dyn std::fmt::Debug) {
        self.record_str(field, &format!("{item:?}"));
    }
}
