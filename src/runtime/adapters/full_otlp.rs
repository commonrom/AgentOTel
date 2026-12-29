use super::OtlpExporter;
use crate::runtime::{
    Item, Record,
    dispatcher::{Adapter, Control, Subscription},
};
use anyhow::Result;

pub(super) struct FullOtlpAdapter(pub OtlpExporter);

impl Adapter for FullOtlpAdapter {
    const BATCHED: bool = true;
    fn subscription(&self) -> Subscription {
        let destinations = &self.0.config;
        let logs = destinations.logs.is_some();
        let traces = destinations.traces.is_some();
        let metrics = destinations.metrics.is_some();
        Box::new(move |signal, _| match signal {
            Item::Log { .. } => logs,
            Item::Span(_) | Item::Trace(_) => traces,
            Item::Metric(_) => metrics,
        })
    }
    fn deliver(&mut self, batch: &[std::sync::Arc<Record>], control: &Control) -> Result<usize> {
        self.0.export(batch, control)
    }
}
