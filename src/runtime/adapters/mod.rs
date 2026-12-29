//! Composition root. Each adapter supplies its own pre-encoding subscription.
#[cfg(feature = "otlp")]
pub mod acknowledged;
#[cfg(feature = "local")]
pub(super) mod archive;
#[cfg(feature = "otlp")]
mod full_otlp;
#[cfg(feature = "local")]
mod local_log;
#[cfg(feature = "local")]
mod log_format;
#[cfg(feature = "otlp")]
mod metric_otlp;
#[cfg(feature = "otlp")]
mod otlp;
#[cfg(feature = "otlp")]
mod settings;
#[cfg(feature = "otlp")]
mod transport;

use super::{InitOptions, dispatcher::Dispatcher};
use anyhow::Result;
#[cfg(feature = "otlp")]
use otlp::OtlpExporter;

#[cfg(feature = "otlp")]
use super::setting;

pub(super) fn install(options: &mut InitOptions, _instance: &str) -> Result<Dispatcher> {
    let mut dispatcher = Dispatcher::with_limits(options.delivery.unwrap_or_default());
    #[cfg(feature = "otlp")]
    if !options.ignore_env && settings::enabled()? {
        let (full, model) = settings::destinations()?;
        let resource = settings::resource(&options.service_name, _instance)?;
        if let Some(config) = full {
            let exporter = OtlpExporter::new(config, &resource);
            dispatcher.register("otlp", full_otlp::FullOtlpAdapter(exporter))?;
        }
        if let Some(config) = model {
            let exporter = OtlpExporter::new(config, &resource);
            dispatcher.register("model-metrics", metric_otlp::MetricOtlpAdapter(exporter))?;
        }
    }
    #[cfg(feature = "local")]
    {
        let path = match &options.local_log {
            Some(p) => Some(p.clone()),
            None if options.ignore_env => None,
            None => super::setting("CODEAGENT_OTEL_LOCAL_LOG")?.map(Into::into),
        };
        if let Some(path) = path {
            use super::Level;
            let configured = if options.ignore_env {
                None
            } else {
                super::setting("CODEAGENT_OTEL_LOCAL_LEVEL")?
            };
            let level = match configured
                .as_deref()
                .map(str::to_ascii_uppercase)
                .as_deref()
            {
                None | Some("INFO") => Level::Info,
                Some("WARN") => Level::Warn,
                Some("ERROR") => Level::Error,
                Some("DEBUG") => Level::Debug,
                _ => anyhow::bail!("invalid CODEAGENT_OTEL_LOCAL_LEVEL"),
            };
            dispatcher.register(
                "local-log",
                local_log::LocalLogAdapter::open(&path, &options.service_name, level)?,
            )?;
        }
    }
    #[cfg(feature = "local")]
    if let Some(archive) = options.archive.take() {
        let capacity = archive.capacity;
        dispatcher.register_bounded("log-archive", archive, capacity)?;
    }
    Ok(dispatcher)
}
