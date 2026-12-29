//! Optional event bridge. Hosts own subscriber installation and any terminal layer.
use super::{AgentOTel, Attributes, ObservationGuard};
use anyhow::{Result, ensure};
use std::sync::Weak;
use tracing::{
    Event, Level, Subscriber,
    field::{Field, Visit},
};
use tracing_subscriber::{
    Layer,
    filter::{LevelFilter, Targets},
    layer::Context,
};

/// Opt-in target filter; never enables a process-wide subscriber on its own.
pub struct LogLayer {
    runtime: Weak<AgentOTel>,
    targets: Targets,
}
impl LogLayer {
    pub(super) fn new(runtime: Weak<AgentOTel>, spec: &str) -> Result<Self> {
        let targets = spec
            .parse::<Targets>()
            .map_err(|_| anyhow::anyhow!("invalid log directives"))?;
        ensure!(
            targets
                .default_level()
                .is_none_or(|level| level == LevelFilter::OFF)
                && targets.iter().next().is_some(),
            "specify application log targets, not a global level"
        );
        Ok(Self { runtime, targets })
    }
}

#[derive(Default)]
struct Fields {
    message: Option<String>,
    attributes: Attributes,
}
impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.record_str(field, &format!("{value:?}"));
    }
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = Some(value.to_owned());
        } else {
            self.attributes.insert(field.name(), value);
        }
    }
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.attributes.insert(field.name(), value);
    }
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.record_i64(field, value.min(i64::MAX as u64) as i64);
    }
    fn record_f64(&mut self, field: &Field, value: f64) {
        self.attributes.insert(field.name(), value);
    }
    fn record_bool(&mut self, field: &Field, value: bool) {
        self.attributes.insert(field.name(), value);
    }
}
impl<S: Subscriber> Layer<S> for LogLayer {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let meta = event.metadata();
        if !self.targets.would_enable(meta.target(), meta.level()) {
            return;
        }
        // Do not feed transport diagnostics back into their own exporter.
        if matches!(
            meta.target().split("::").next(),
            Some(
                "agent_otel"
                    | "reqwest"
                    | "hyper"
                    | "hyper_util"
                    | "rustls"
                    | "tokio"
                    | "tower"
                    | "h2"
                    | "opentelemetry"
                    | "opentelemetry_sdk"
            )
        ) {
            return;
        }
        let Some(lease) = ObservationGuard::acquire(&self.runtime) else {
            return;
        };
        let mut fields = Fields::default();
        event.record(&mut fields);
        let mut attrs = fields.attributes;
        attrs.insert_reserved("log.target", meta.target());
        if let Some(line) = meta.line() {
            attrs.insert_reserved("code.line.number", i64::from(line));
        }
        if let Some(module) = meta.module_path() {
            attrs.insert_reserved("code.module.name", module);
        }
        let message = fields.message.unwrap_or_else(|| meta.target().to_owned());
        match *meta.level() {
            Level::ERROR => lease.log.error_with(message, attrs),
            Level::WARN => lease.log.warn_with(message, attrs),
            Level::INFO => lease.log.info_with(message, attrs),
            _ => lease.log.debug_with(message, attrs),
        }
    }
}
