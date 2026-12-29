use super::OtlpExporter;
use crate::runtime::{
    Record, Signal,
    dispatcher::{Adapter, Subscription},
};
use anyhow::Result;

pub(super) struct FullOtlpAdapter(pub OtlpExporter);

impl Adapter for FullOtlpAdapter {
    fn subscription(&self) -> Subscription {
        let destinations = &self.0.config;
        let logs = destinations.logs.is_some();
        let traces = destinations.traces.is_some();
        let metrics = destinations.metrics.is_some();
        Box::new(move |signal, _| match signal {
            Signal::Log { .. } => logs,
            Signal::Span { .. } => traces,
            Signal::Metric { .. } => metrics,
        })
    }
    fn deliver(&mut self, record: &Record) -> Result<()> {
        self.0.export(record)
    }
}
