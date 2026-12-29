use super::log_format::{self, Formatter, Line};
use crate::runtime::{
    Item, Level, Record, Signal,
    dispatcher::{Adapter, Control, Subscription},
};
use anyhow::{Result, bail, ensure};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) struct LocalLogAdapter {
    path: PathBuf,
    file: Option<File>,
    bytes: u64,
    format: Formatter,
    service: String,
    minimum: Level,
}
fn append(path: &Path) -> Result<File> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        ensure!(meta.is_file(), "expected a regular log file");
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    Ok(options.open(path)?)
}
impl LocalLogAdapter {
    pub(super) fn open(path: &Path, service: &str, minimum: Level) -> Result<Self> {
        let format = log_format::select(path.extension().and_then(|ext| ext.to_str()))?;
        let file = append(path)?;
        Ok(Self {
            path: path.into(),
            bytes: file.metadata()?.len(),
            file: Some(file),
            format,
            service: service.into(),
            minimum,
        })
    }
    fn archive(&self, index: usize) -> PathBuf {
        let mut path = self.path.as_os_str().to_os_string();
        path.push(format!(".{index}"));
        path.into()
    }
    fn rotate(&mut self, keep: usize) -> Result<()> {
        self.file.take();
        for i in (1..=keep).rev() {
            let old = if i == 1 {
                self.path.clone()
            } else {
                self.archive(i - 1)
            };
            let new = self.archive(i);
            if let Ok(meta) = fs::symlink_metadata(&old) {
                ensure!(meta.is_file(), "rotation expects regular files");
            }
            if let Ok(meta) = fs::symlink_metadata(&new) {
                ensure!(meta.is_file(), "invalid rotation target");
            }
            if let Err(e) = fs::rename(old, new)
                && e.kind() != io::ErrorKind::NotFound
            {
                return Err(e.into());
            }
        }
        self.bytes = 0;
        Ok(())
    }
}
impl Adapter for LocalLogAdapter {
    fn subscription(&self) -> Subscription {
        let min = self.minimum;
        Box::new(move |item, _| matches!(item, Item::Log {level,..} if level>=min))
    }
    fn deliver(&mut self, batch: &[Arc<Record>], control: &Control) -> Result<usize> {
        let record = &batch[0];
        let Signal::Log {
            level,
            message,
            context,
            ..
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
        let mut data = (self.format)(&line)?;
        data.push('\n');
        let size = data.len() as u64;
        if self.bytes > 0 && self.bytes.saturating_add(size) > control.limits.rotate_bytes {
            self.rotate(control.limits.keep_files)?;
        }
        if self.file.is_none() {
            self.file = Some(append(&self.path)?);
        }
        self.file
            .as_mut()
            .expect("open file")
            .write_all(data.as_bytes())?;
        self.bytes += size;
        Ok(1)
    }
}
