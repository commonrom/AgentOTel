use super::log_format::{self, Formatter, Line};
use crate::runtime::{
    Item, Level, Record, Signal,
    dispatcher::{Adapter, Subscription},
};
use anyhow::{Result, bail};
use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::Path,
};

pub(super) struct LocalLogAdapter {
    file: File,
    format: Formatter,
    service: String,
}

impl LocalLogAdapter {
    pub(super) fn open(path: &Path, service: &str) -> Result<Self> {
        let format = log_format::select(path.extension().and_then(|ext| ext.to_str()))?;
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        Ok(Self {
            file: options.open(path)?,
            format,
            service: service.to_owned(),
        })
    }
}

impl Adapter for LocalLogAdapter {
    fn subscription(&self) -> Subscription {
        Box::new(|signal, _| matches!(signal, Item::Log { level, .. } if level >= Level::Info))
    }
    fn deliver(&mut self, record: &Record) -> Result<()> {
        let Signal::Log {
            level,
            message,
            context,
        } = &record.signal
        else {
            bail!("expected a log")
        };
        let line = Line::new(
            &self.service,
            record.time_ns,
            *level,
            message,
            context.as_ref(),
            &record.attributes,
        );
        writeln!(self.file, "{}", (self.format)(&line)?)?;
        Ok(())
    }
}
