//! Typed identifiers. Producers cannot construct arbitrary instruments or metric labels.
use crate::Attributes;

/// The wire type is part of the declaration, never supplied by a caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricKind {
    Gauge,
    Counter,
    Histogram,
}

/// Backwards-compatible name for the catalog descriptor.
pub type GaugeDef = MetricDef;

/// The dispatcher uses this descriptor after the typed dimension values are encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetricDef {
    kind: MetricKind,
    name: &'static str,
    unit: &'static str,
    keys: &'static [&'static str],
}

impl MetricDef {
    pub fn kind(self) -> MetricKind {
        self.kind
    }
    pub fn name(self) -> &'static str {
        self.name
    }
    pub fn unit(self) -> &'static str {
        self.unit
    }
    pub fn dimension_keys(self) -> &'static [&'static str] {
        self.keys
    }
}

// Keep instrument classes distinct even when their dimension types agree.
macro_rules! instrument {
    ($ty:ident) => {
        #[derive(Debug, Clone, Copy)]
        pub struct $ty<D> {
            pub(crate) def: MetricDef,
            #[cfg_attr(not(feature = "runtime"), allow(dead_code))]
            pub(crate) encode: fn(D) -> Attributes,
        }
        impl<D> $ty<D> {
            pub fn name(&self) -> &'static str {
                self.def.name
            }
            pub fn unit(&self) -> &'static str {
                self.def.unit
            }
            pub fn descriptor(&self) -> MetricDef {
                self.def
            }
        }
    };
}
instrument!(Gauge);
instrument!(Counter);
instrument!(Histogram);

#[derive(Debug, Clone, Copy)]
pub enum ModelTier {
    Fast,
    Standard,
}

#[derive(Debug, Clone, Copy)]
pub struct ModelDims {
    pub tier: ModelTier,
    pub streaming: bool,
}

impl ModelDims {
    const TIER: &'static str = "model.tier";
    const STREAMING: &'static str = "streaming";
    const KEYS: &'static [&'static str] = &[Self::TIER, Self::STREAMING];
    fn attributes(self) -> Attributes {
        let tier = match self.tier {
            ModelTier::Fast => "fast",
            ModelTier::Standard => "standard",
        };
        Attributes::new()
            .with(Self::TIER, tier)
            .with(Self::STREAMING, self.streaming)
    }
}

#[derive(Debug, Clone, Copy)]
pub enum QueueKind {
    Input,
    Render,
}

impl QueueKind {
    const KIND: &'static str = "queue.kind";
    const KEYS: &'static [&'static str] = &[Self::KIND];
    fn attributes(self) -> Attributes {
        let kind = match self {
            Self::Input => "input",
            Self::Render => "render",
        };
        Attributes::new().with(Self::KIND, kind)
    }
}

/// No dynamic labels are permitted on process-wide counters.
#[derive(Debug, Clone, Copy)]
pub struct NoDimensions;
impl NoDimensions {
    const KEYS: &'static [&'static str] = &[];
    fn attributes(self) -> Attributes {
        Attributes::new()
    }
}

pub mod metrics {
    use super::{
        Counter, Gauge, Histogram, MetricDef, MetricKind, ModelDims, NoDimensions, QueueKind,
    };

    macro_rules! instruments {
        ($($id:ident => $kind:ident($name:literal, $unit:literal, $dims:ident)),+ $(,)?) => {
            $(pub const $id: $kind<$dims> = $kind {
                def: MetricDef {kind: MetricKind::$kind, name: $name, unit: $unit, keys: $dims::KEYS },
                encode: $dims::attributes,
            };)+
            pub const ALL: &[MetricDef] = &[$($id.def),+];
        };
    }
    instruments! {
        PROCESS_STARTS => Counter("process.starts", "{start}", NoDimensions),
        INTERACTIONS => Counter("ui.interactions", "{interaction}", NoDimensions),
        MODEL_LATENCY => Gauge("model.latency", "ms", ModelDims),
        MODEL_TOKENS => Gauge("model.tokens", "{token}", ModelDims),
        QUEUE_DEPTH => Gauge("queue.depth", "{item}", QueueKind),
        MODEL_REQUESTS => Counter("model.requests", "{request}", ModelDims),
        QUEUE_DROPPED => Counter("queue.dropped", "{item}", QueueKind),
        MODEL_DURATION => Histogram("model.duration", "ms", ModelDims),
        QUEUE_WAIT => Histogram("queue.wait", "ms", QueueKind),
    }
}

macro_rules! operations {
    ($module:ident: $kind:ident { $($id:ident => $name:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct $kind(&'static str);
        impl $kind { pub fn name(self) -> &'static str { self.0 } }
        pub mod $module {
            use super::$kind;
            $(pub const $id: $kind = $kind($name);)+
            pub const ALL: &[$kind] = &[$($id),+];
        }
    };
}

operations!(traces: TraceDef {
    AGENT_TURN => "agent.turn",
    STARTUP => "process.startup",
    BACKGROUND => "process.background",
    UI_ACTION => "ui.action",
    TUI_RENDER => "tui.render",
});
operations!(spans: SpanDef {
    MODEL_CALL => "model.call",
    SDK_REQUEST => "sdk.request",
    HANDLE_REQUEST => "request.handle",
    TOOL_CALL => "tool.call",
    SERVICE_OPEN => "service.open",
    SUBMIT => "request.submit",
    SUBSCRIPTION => "stream.subscription",
    SESSION_CREATE => "session.create",
    RECONNECT => "stream.reconnect",
    DRAW_FRAME => "tui.draw_frame",
});
