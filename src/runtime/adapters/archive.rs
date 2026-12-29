//! A local subscription with a host-defined schema. The application supplies
//! only its final persistence operation, never an exporter or a work queue.
use crate::runtime::{
    Attributes, Item, Level, Record, Signal,
    dispatcher::{Adapter, Control, Subscription},
};
use anyhow::{Result, bail};
use std::{io, sync::Arc};

/// A borrowed, already sanitized log on the archive worker. Correlation is
/// captured at emission time. Journey and session are in `attributes`.
pub struct LogEntry<'a> {
    pub time_ns: u64,
    pub level: Level,
    pub message: &'a str,
    pub attributes: &'a Attributes,
    pub trace_id: Option<String>,
    pub span_id: Option<String>,
    pub parent_span_id: Option<String>,
}

pub(in crate::runtime) struct Archive {
    pub(super) capacity: usize,
    write: Box<dyn FnMut(LogEntry<'_>) -> io::Result<()> + Send>,
}

impl Archive {
    pub(in crate::runtime) fn new(
        capacity: usize,
        write: impl FnMut(LogEntry<'_>) -> io::Result<()> + Send + 'static,
    ) -> Self {
        Self {
            capacity,
            write: Box::new(write),
        }
    }
}

impl Adapter for Archive {
    fn subscription(&self) -> Subscription {
        Box::new(|item, _| matches!(item, Item::Log { .. }))
    }
    fn deliver(&mut self, batch: &[Arc<Record>], _: &Control) -> Result<usize> {
        let record = &batch[0];
        let Signal::Log {
            level,
            message,
            context,
            parent,
        } = &record.signal
        else {
            bail!("expected a log")
        };
        (self.write)(LogEntry {
            time_ns: record.time_ns,
            level: *level,
            message,
            attributes: &record.attributes,
            trace_id: context.as_ref().map(|sc| sc.trace_id().to_string()),
            span_id: context.as_ref().map(|sc| sc.span_id().to_string()),
            parent_span_id: parent.map(|id| id.to_string()),
        })?;
        Ok(1)
    }
}
