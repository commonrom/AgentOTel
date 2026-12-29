use crate::runtime::{Attributes, Record, RequestContext, Signal, dispatcher::Dispatcher, now_ns};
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
    pub(super) context: Option<RequestContext>,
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
    pub(super) fn new(dispatcher: Arc<Dispatcher>, context: Option<RequestContext>) -> Self {
        Self {
            dispatcher,
            context,
        }
    }

    level_methods!(debug, debug_with, Debug);
    level_methods!(info, info_with, Info);
    level_methods!(warn, warn_with, Warn);
    level_methods!(error, error_with, Error);

    fn emit(&self, level: Level, message: String, mut attributes: Attributes) {
        let ctx = self.context.clone().or_else(RequestContext::current);
        if let Some(id) = ctx.as_ref().and_then(RequestContext::session_id) {
            attributes.insert_reserved("session_id", id);
        }
        self.dispatcher.publish(Record {
            time_ns: now_ns(),
            signal: Signal::Log {
                level,
                message: crate::privacy::sanitize(message, 8192),
                #[cfg(feature = "local")]
                parent: ctx.as_ref().and_then(|c| c.parent),
                context: ctx.map(|c| c.span),
            },
            attributes,
        });
    }
}
