use crate::runtime::{Attributes, Gauge, GaugeDef, Record, Signal, dispatcher::Dispatcher, now_ns};
use std::sync::Arc;

/// Metric recording only. The instrument determines its allowed dimension type.
pub struct Metrics {
    pub(super) dispatcher: Arc<Dispatcher>,
}

impl Metrics {
    /// The catalog supplies the instrument name and unit.
    /// ```compile_fail
    /// # fn example(otel: &agent_otel::AgentOTel) {
    /// otel.metric.gauge("undeclared.metric", 7);
    /// # }
    /// ```
    /// ```compile_fail
    /// let forged = agent_otel::Gauge("undeclared.metric", "ms");
    /// ```
    pub fn gauge<D>(&self, metric: Gauge<D>, value: i64) {
        self.emit_gauge(metric.def, value, Attributes::new());
    }

    /// Arbitrary log/span attributes and another metric's dimensions cannot be passed here.
    /// ```compile_fail
    /// # use agent_otel::{AgentOTel, Attributes, metrics};
    /// # fn example(otel: &AgentOTel) {
    /// otel.metric.gauge_with(metrics::MODEL_LATENCY, 240, Attributes::new().with("user.id", "u-123"));
    /// # }
    /// ```
    /// ```compile_fail
    /// # use agent_otel::{AgentOTel, QueueKind, metrics};
    /// # fn example(otel: &AgentOTel) {
    /// otel.metric.gauge_with(metrics::MODEL_TOKENS, 10, QueueKind::Render);
    /// # }
    /// ```
    pub fn gauge_with<D>(&self, metric: Gauge<D>, value: i64, dimensions: D) {
        self.emit_gauge(metric.def, value, (metric.encode)(dimensions));
    }

    fn emit_gauge(&self, metric: GaugeDef, value: i64, attributes: Attributes) {
        self.dispatcher.publish(Record {
            time_ns: now_ns(),
            signal: Signal::Gauge { metric, value },
            attributes,
        });
    }
}
