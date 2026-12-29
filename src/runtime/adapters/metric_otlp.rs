use super::OtlpExporter;
use crate::runtime::{
    Record, Signal,
    dispatcher::{Adapter, Subscription},
    metrics,
};
use anyhow::Result;

pub(super) struct MetricOtlpAdapter(pub OtlpExporter);

impl Adapter for MetricOtlpAdapter {
    fn subscription(&self) -> Subscription {
        Box::new(|signal, _| {
            matches!(signal, Signal::Metric { metric, .. }
            if [metrics::MODEL_LATENCY.def, metrics::MODEL_TOKENS.def].contains(metric))
        })
    }

    fn deliver(&mut self, record: &Record) -> Result<()> {
        self.0.export(record)
    }
}
