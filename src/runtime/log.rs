use crate::runtime::{Attributes, Record, Signal, SpanContext, dispatcher::Dispatcher, now_ns};
use std::sync::Arc;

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

/// Inside an instrumented scope, ordinary log calls inherit the current span.
pub struct Logger {
    dispatcher: Arc<Dispatcher>,
    context: Option<SpanContext>,
}

macro_rules! level_methods {
    ($name:ident, $with:ident, $level:ident) => {
        pub fn $name(&self, message: impl Into<String>) {
            self.$with(message, Attributes::new());
        }
        pub fn $with(&self, message: impl Into<String>, attributes: Attributes) {
            self.emit(Level::$level, message.into(), attributes);
        }
    };
}

impl Logger {
    pub(super) fn new(dispatcher: Arc<Dispatcher>, context: Option<SpanContext>) -> Self {
        Self {
            dispatcher,
            context,
        }
    }

    level_methods!(debug, debug_with, Debug);
    level_methods!(info, info_with, Info);
    level_methods!(warn, warn_with, Warn);
    level_methods!(error, error_with, Error);

    fn emit(&self, level: Level, message: String, attributes: Attributes) {
        self.dispatcher.publish(Record {
            time_ns: now_ns(),
            signal: Signal::Log {
                level,
                message,
                context: self.context.clone().or_else(super::span::current),
            },
            attributes,
        });
    }
}
