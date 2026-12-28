use super::AgentOTel;
use anyhow::{Result, ensure};
use std::{
    ops::Deref,
    sync::{Arc, Mutex, Weak},
};
use uuid::Uuid;

/// The first initialization owns output configuration until the last lease ends.
#[derive(Default)]
pub struct InitOptions {
    pub(super) service_name: String,
    pub(super) instance_id: Option<String>,
    pub(super) ignore_env: bool,
    #[cfg(feature = "local")]
    pub(super) local_log: Option<std::path::PathBuf>,
}

impl InitOptions {
    pub fn builder() -> InitOptionsBuilder {
        InitOptionsBuilder(Self::default())
    }
}

pub struct InitOptionsBuilder(InitOptions);
impl InitOptionsBuilder {
    pub fn service_name(mut self, name: impl Into<String>) -> Self {
        self.0.service_name = name.into();
        self
    }
    pub fn instance_id(mut self, id: impl Into<String>) -> Self {
        self.0.instance_id = Some(id.into());
        self
    }
    /// Explicit file destination; takes precedence over CODEAGENT_OTEL_LOCAL_LOG.
    #[cfg(feature = "local")]
    pub fn local_log(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        self.0.local_log = Some(path.into());
        self
    }
    /// Ignore all AgentOTel environment settings, including remote destinations.
    pub fn without_env(mut self) -> Self {
        self.0.ignore_env = true;
        self
    }
    pub fn build(self) -> InitOptions {
        self.0
    }
}

static PROCESS: Mutex<Weak<AgentOTel>> = Mutex::new(Weak::new());

/// The process registry holds a weak pointer, never a permanent reference.
#[must_use = "keep the guard until producers stop; the last guard drains all workers"]
pub struct ObservationGuard(Option<Arc<AgentOTel>>);

impl Deref for ObservationGuard {
    type Target = AgentOTel;
    fn deref(&self) -> &AgentOTel {
        self.0.as_deref().expect("live runtime lease")
    }
}

impl ObservationGuard {
    pub fn runtime(&self) -> &AgentOTel {
        self
    }

    /// Release this lease. Only the last caller drains the queues and gets counts.
    pub fn shutdown(mut self) -> Result<Option<Vec<(&'static str, usize)>>> {
        self.release()
    }

    fn release(&mut self) -> Result<Option<Vec<(&'static str, usize)>>> {
        let Some(runtime) = self.0.take() else {
            return Ok(None);
        };
        // Serialize the last drain with the next initialization. Workers never use PROCESS.
        let _lock = PROCESS.lock().unwrap_or_else(|e| e.into_inner());
        Arc::into_inner(runtime).map(AgentOTel::finish).transpose()
    }
}

impl Drop for ObservationGuard {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

/// Borrow the existing runtime without initializing a new exporter or changing config.
pub fn global() -> Option<ObservationGuard> {
    PROCESS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .upgrade()
        .map(|r| ObservationGuard(Some(r)))
}

/// Start or reuse a process runtime. Conflicting service/instance identities are rejected.
pub fn init(mut options: InitOptions) -> Result<ObservationGuard> {
    let mut registry = PROCESS.lock().unwrap_or_else(|e| e.into_inner());
    #[cfg(feature = "otlp")]
    if !options.ignore_env
        && let Some(service) = super::adapters::setting("OTEL_SERVICE_NAME")?
    {
        options.service_name = service;
    }
    ensure!(
        !options.service_name.trim().is_empty(),
        "service.name cannot be empty"
    );
    if let Some(runtime) = registry.upgrade() {
        ensure!(
            runtime.service_name == options.service_name
                && options
                    .instance_id
                    .as_ref()
                    .is_none_or(|id| id == &runtime.instance_id),
            "different service or instance already initialized"
        );
        return Ok(ObservationGuard(Some(runtime)));
    }
    let instance = options
        .instance_id
        .take()
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    ensure!(!instance.trim().is_empty(), "instance ID cannot be empty");
    #[cfg(any(feature = "local", feature = "otlp"))]
    let dispatcher = super::adapters::install(&options, &instance)?;
    #[cfg(not(any(feature = "local", feature = "otlp")))]
    let dispatcher = super::Dispatcher::default();
    let runtime = Arc::new(AgentOTel::new(options.service_name, instance, dispatcher));
    *registry = Arc::downgrade(&runtime);
    Ok(ObservationGuard(Some(runtime)))
}
