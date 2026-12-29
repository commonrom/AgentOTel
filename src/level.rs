#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "DEBUG",
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        }
    }
}

pub(crate) trait LogTarget<A>: Sync {
    fn emit(&self, level: Level, message: String, attributes: A);
}

/// One pending log entry. The level method consumes it; dropping it emits nothing.
#[must_use = "finish the entry with debug, info, warn or error"]
pub struct LogEntry<'a, A> {
    pub(crate) logger: &'a dyn LogTarget<A>,
    pub(crate) attrs: A,
}

impl<A> LogEntry<'_, A> {
    pub fn debug(self, message: impl Into<String>) {
        self.logger.emit(Level::Debug, message.into(), self.attrs);
    }
    pub fn info(self, message: impl Into<String>) {
        self.logger.emit(Level::Info, message.into(), self.attrs);
    }
    pub fn warn(self, message: impl Into<String>) {
        self.logger.emit(Level::Warn, message.into(), self.attrs);
    }
    pub fn error(self, message: impl Into<String>) {
        self.logger.emit(Level::Error, message.into(), self.attrs);
    }
}
