//! Opt-in interop with native OpenTelemetry instrumentation. There is no periodic
//! reader and no implicit exporter. The host decides when to take a snapshot.
use opentelemetry::{
    metrics::{Meter, MeterProvider},
    trace::TracerProvider,
};
use opentelemetry_sdk::{
    Resource,
    error::{OTelSdkError, OTelSdkResult},
    metrics::{
        InstrumentKind, ManualReader, Pipeline, SdkMeterProvider, Temporality,
        data::ResourceMetrics, reader::MetricReader,
    },
    trace::{SdkTracer, SdkTracerProvider},
};
use std::{
    sync::{Arc, LazyLock, RwLock, Weak},
    time::Duration,
};

// The SDK takes ownership of a reader on registration. Retain the same reader
// for explicit pulls instead of adding a second collection pipeline.
#[derive(Clone, Debug, Default)]
struct Pull(Arc<ManualReader>);

impl MetricReader for Pull {
    fn temporality(&self, instrument: InstrumentKind) -> Temporality {
        self.0.temporality(instrument)
    }
    fn register_pipeline(&self, producer: Weak<Pipeline>) {
        self.0.register_pipeline(producer);
    }
    fn collect(&self, target: &mut ResourceMetrics) -> OTelSdkResult {
        self.0.collect(target)
    }
    fn shutdown_with_timeout(&self, budget: Duration) -> OTelSdkResult {
        self.0.shutdown_with_timeout(budget)
    }
    fn force_flush(&self) -> OTelSdkResult {
        self.0.force_flush()
    }
}

/// Shared native instruments, including asynchronous callbacks and floating
/// point histograms. Cloning the handle never registers another reader.
#[derive(Debug, Clone)]
pub struct PullMetrics {
    source: Pull,
    sdk: SdkMeterProvider,
}

impl PullMetrics {
    /// Isolated collector for tooling. Applications should use `AgentOTel::native_metrics`.
    pub fn isolated(resource: Resource) -> Self {
        let source = Pull::default();
        let sdk = SdkMeterProvider::builder()
            .with_resource(resource)
            .with_reader(source.clone())
            .build();
        Self { source, sdk }
    }

    pub fn meter(&self, name: &'static str) -> Meter {
        self.sdk.meter(name)
    }
    pub fn provider(&self) -> &SdkMeterProvider {
        &self.sdk
    }
    /// For third-party libraries that call `opentelemetry::global::meter`.
    pub fn install_global(&self) {
        opentelemetry::global::set_meter_provider(self.sdk.clone());
    }
    /// Cumulative, including dimensions, exemplars and explicit histogram bounds.
    pub fn collect(&self) -> Result<ResourceMetrics, OTelSdkError> {
        let mut data = ResourceMetrics::default();
        self.source.collect(&mut data)?;
        Ok(data)
    }
    pub fn shutdown(&self) -> OTelSdkResult {
        self.sdk.shutdown()
    }
}

enum Source {
    Context(SdkTracerProvider),
    Custom(SdkTracerProvider),
}

static TRACING: LazyLock<RwLock<Source>> = LazyLock::new(|| {
    let passive = SdkTracerProvider::builder()
        .with_resource(Resource::builder_empty().build())
        .build();
    RwLock::new(Source::Context(passive))
});

/// Bind an externally instrumented library once. This can replace the passive
/// context source, never an exporter. In-flight tracers retain their own source.
pub fn install_tracing(provider: SdkTracerProvider) -> Result<(), SdkTracerProvider> {
    let mut slot = TRACING.write().unwrap_or_else(|e| e.into_inner());
    if matches!(*slot, Source::Custom(_)) {
        return Err(provider);
    }
    *slot = Source::Custom(provider);
    Ok(())
}

pub fn has_custom_tracing() -> bool {
    matches!(
        *TRACING.read().unwrap_or_else(|e| e.into_inner()),
        Source::Custom(_)
    )
}

/// Native libraries get real span contexts without a second export by default.
pub fn tracer(scope: &'static str) -> SdkTracer {
    let handle = TRACING.read().unwrap_or_else(|e| e.into_inner());
    match &*handle {
        Source::Context(source) | Source::Custom(source) => source.tracer(scope),
    }
}

/// Select a catalog entry for work already started by a native instrumentation
/// library. The library still owns its span, not the output pipeline.
#[derive(Debug, Clone, Copy)]
pub enum Declaration {
    Trace(crate::TraceDef),
    Span(crate::SpanDef),
}
