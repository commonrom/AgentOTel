//! Both API surfaces must agree on who owns the process, even with Cargo feature unification.
use std::sync::{Mutex, MutexGuard};

pub(crate) struct Process {
    #[cfg(feature = "runtime")]
    pub legacy: std::sync::Weak<crate::AgentOTel>,
    #[cfg(feature = "topics")]
    pub topics: bool,
}

pub(crate) fn lock() -> MutexGuard<'static, Process> {
    static PROCESS: Mutex<Process> = Mutex::new(Process {
        #[cfg(feature = "runtime")]
        legacy: std::sync::Weak::new(),
        #[cfg(feature = "topics")]
        topics: false,
    });
    PROCESS.lock().unwrap_or_else(|e| e.into_inner())
}
