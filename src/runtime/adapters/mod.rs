//! Composition root. Each adapter supplies its own pre-encoding subscription.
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

use super::{InitOptions, dispatcher::Dispatcher};
use anyhow::Result;
#[cfg(feature = "otlp")]
use otlp::OtlpExporter;

pub(super) fn setting(name: &str) -> Result<Option<String>> {
    match std::env::var(name) {
        Ok(s) if s.trim().is_empty() => Ok(None),
        Ok(s) => Ok(Some(s)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(_) => anyhow::bail!("{name} must be valid Unicode"),
    }
}

pub(super) fn install(options: &InitOptions, _instance: &str) -> Result<Dispatcher> {
    let mut dispatcher = Dispatcher::default();
    #[cfg(feature = "otlp")]
    if !options.ignore_env && settings::enabled()? {
        let (full, model) = settings::destinations()?;
        if let Some(config) = full {
            let exporter = OtlpExporter::new(config, &options.service_name, _instance);
            dispatcher.register("otlp", full_otlp::FullOtlpAdapter(exporter))?;
        }
        if let Some(config) = model {
            let exporter = OtlpExporter::new(config, &options.service_name, _instance);
            dispatcher.register("model-metrics", metric_otlp::MetricOtlpAdapter(exporter))?;
        }
    }
    #[cfg(feature = "local")]
    {
        let path = match &options.local_log {
            Some(p) => Some(p.clone()),
            None if options.ignore_env => None,
            None => setting("CODEAGENT_OTEL_LOCAL_LOG")?.map(Into::into),
        };
        if let Some(path) = path {
            dispatcher.register(
                "local-log",
                local_log::LocalLogAdapter::open(&path, &options.service_name)?,
            )?;
        }
    }
    Ok(dispatcher)
}
