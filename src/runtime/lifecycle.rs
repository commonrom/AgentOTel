use super::AgentOTel;
use anyhow::{Result, ensure};
use std::{
    ops::Deref,
    sync::{Arc, Mutex, Weak},
};
use uuid::Uuid;

/// Stable identity for early startup diagnostics and hosts that keep one journey
/// across multiple runtime leases. This is not a trace ID or a wire parent.
pub fn process_journey_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| Uuid::new_v4().simple().to_string())
}

/// The first initialization owns output configuration until the last lease ends.
#[derive(Default)]
pub struct InitOptions {
    pub(super) service_name: String,
    pub(super) instance_id: Option<String>,
    pub(super) delivery: Option<super::Delivery>,
    pub(super) ignore_env: bool,
    process_journey: bool,
    #[cfg(feature = "local")]
    pub(super) local_log: Option<std::path::PathBuf>,
    #[cfg(feature = "local")]
    pub(super) archive: Option<super::adapters::archive::Archive>,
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
    /// Share the process identity with code that must log before initialization.
    /// Without this option, each new runtime retains its own independent journey.
    pub fn process_journey(mut self) -> Self {
        self.0.process_journey = true;
        self
    }
    pub fn instance_id(mut self, id: impl Into<String>) -> Self {
        self.0.instance_id = Some(id.into());
        self
    }
    /// Explicit numeric limits replace all environment-based delivery tuning.
    pub fn delivery(mut self, options: super::Delivery) -> Self {
        self.0.delivery = Some(options);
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
    /// Deliver sanitized, typed logs on a dedicated bounded worker. Use this
    /// for host-specific file layouts alongside, or instead of, a file path.
    /// A callback must not re-enter the runtime or hold a lease. Errors count
    /// as failed records, not retries. Install only on the initial host lease.
    #[cfg(feature = "local")]
    pub fn log_archive(
        mut self,
        capacity: usize,
        write: impl FnMut(super::LogEntry<'_>) -> std::io::Result<()> + Send + 'static,
    ) -> Self {
        self.0.archive = Some(super::adapters::archive::Archive::new(capacity, write));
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
    pub(super) fn acquire(runtime: &Weak<AgentOTel>) -> Option<Self> {
        runtime.upgrade().map(|r| Self(Some(r)))
    }
    /// A non-owning `tracing` event layer. For example `application=info,application::io=warn`.
    #[cfg(feature = "directives")]
    pub fn log_layer(&self, targets: &str) -> Result<super::LogLayer> {
        super::LogLayer::new(
            Arc::downgrade(self.0.as_ref().expect("live runtime lease")),
            targets,
        )
    }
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
    ObservationGuard::acquire(&PROCESS.lock().unwrap_or_else(|e| e.into_inner()))
}

fn valid_identity(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= 256
        && !value.chars().any(char::is_control)
        && crate::privacy::sanitize(value.to_owned(), 256) == value
}

/// Start or reuse a process runtime. Conflicting service/instance identities are rejected.
pub fn init(mut options: InitOptions) -> Result<ObservationGuard> {
    let mut registry = PROCESS.lock().unwrap_or_else(|e| e.into_inner());
    #[cfg(feature = "otlp")]
    if !options.ignore_env
        && let Some(service) = super::setting("OTEL_SERVICE_NAME")?
    {
        options.service_name = service;
    }
    ensure!(
        valid_identity(&options.service_name),
        "invalid service.name"
    );
    if let Some(runtime) = registry.upgrade() {
        #[cfg(feature = "local")]
        ensure!(
            options.archive.is_none(),
            "cannot replace the running log archive"
        );
        ensure!(
            (!options.process_journey || runtime.journey_id() == process_journey_id())
                && runtime.service_name == options.service_name
                && options
                    .instance_id
                    .as_ref()
                    .is_none_or(|id| id == &runtime.instance_id),
            "different service or instance already initialized"
        );
        return Ok(ObservationGuard(Some(runtime)));
    }
    let read_limits = !options.ignore_env && options.delivery.is_none();
    options.delivery = Some(
        options
            .delivery
            .unwrap_or_default()
            .validated(read_limits)?,
    );
    let instance = options
        .instance_id
        .take()
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    ensure!(valid_identity(&instance), "invalid instance ID");
    #[cfg(any(feature = "local", feature = "otlp"))]
    let dispatcher = super::adapters::install(&mut options, &instance)?;
    #[cfg(not(any(feature = "local", feature = "otlp")))]
    let dispatcher = super::Dispatcher::default();
    let mut dispatcher = dispatcher;
    if options.process_journey {
        dispatcher.journey_id = process_journey_id().to_owned();
    }
    let runtime = Arc::new(AgentOTel::new(options.service_name, instance, dispatcher));
    *registry = Arc::downgrade(&runtime);
    Ok(ObservationGuard(Some(runtime)))
}
