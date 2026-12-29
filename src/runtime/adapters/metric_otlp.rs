use super::OtlpExporter;
use crate::runtime::{
    Item, Record,
    dispatcher::{Adapter, Control, Subscription},
    metrics,
};
use anyhow::Result;

pub(super) struct MetricOtlpAdapter(pub OtlpExporter);

impl Adapter for MetricOtlpAdapter {
    const BATCHED: bool = true;
    fn subscription(&self) -> Subscription {
        Box::new(|signal, _| {
            matches!(signal, Item::Metric(metric)
            if [metrics::MODEL_LATENCY.def, metrics::MODEL_TOKENS.def].contains(&metric))
        })
    }

    fn deliver(&mut self, batch: &[std::sync::Arc<Record>], control: &Control) -> Result<usize> {
        self.0.export(batch, control)
    }
}
