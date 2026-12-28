//! Typed identifiers. Producers cannot construct arbitrary instruments or metric labels.
use crate::Attributes;

/// The dispatcher uses this descriptor after the typed dimension values are encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GaugeDef {
    name: &'static str,
    unit: &'static str,
    keys: &'static [&'static str],
}

impl GaugeDef {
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

/// Only this module can bind a dimension type to a metric.
#[derive(Debug, Clone, Copy)]
pub struct Gauge<D> {
    pub(crate) def: GaugeDef,
    #[cfg_attr(not(feature = "runtime"), allow(dead_code))]
    pub(crate) encode: fn(D) -> Attributes,
}

impl<D> Gauge<D> {
    pub fn name(&self) -> &'static str {
        self.def.name
    }
    pub fn unit(&self) -> &'static str {
        self.def.unit
    }
}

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

pub mod metrics {
    use super::{Gauge, GaugeDef, ModelDims, QueueKind};

    macro_rules! gauges {
        ($($id:ident => ($name:literal, $unit:literal, $dims:ident)),+ $(,)?) => {
            $(pub const $id: Gauge<$dims> = Gauge {
                def: GaugeDef { name: $name, unit: $unit, keys: $dims::KEYS },
                encode: $dims::attributes,
            };)+
            pub const ALL: &[GaugeDef] = &[$($id.def),+];
        };
    }
    gauges! {
        MODEL_LATENCY => ("model.latency", "ms", ModelDims),
        MODEL_TOKENS => ("model.tokens", "{token}", ModelDims),
        QUEUE_DEPTH => ("queue.depth", "{item}", QueueKind),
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
    TUI_RENDER => "tui.render",
});
operations!(spans: SpanDef {
    MODEL_CALL => "model.call",
    SDK_REQUEST => "sdk.request",
    HANDLE_REQUEST => "request.handle",
    TOOL_CALL => "tool.call",
    DRAW_FRAME => "tui.draw_frame",
});
