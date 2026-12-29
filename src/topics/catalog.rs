//! The application declares qualified names. Registration is explicit, never lazy.
use super::{MetricDef, MetricKind, SpanKind};
use anyhow::{Result, ensure};
use std::collections::BTreeMap;

/// A root span declaration, not a second runtime object or signal. The newtype
/// prevents starting a root through a child API (and vice versa).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TraceDef(SpanDef);

impl TraceDef {
    pub const fn new(name: &'static str) -> Self {
        Self(SpanDef::new(name))
    }

    #[must_use]
    pub const fn kind(self, kind: SpanKind) -> Self {
        Self(self.0.kind(kind))
    }

    pub fn root(&self) -> &SpanDef {
        &self.0
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SpanDef {
    pub name: &'static str,
    pub kind: SpanKind,
}

impl SpanDef {
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            kind: SpanKind::Internal,
        }
    }

    #[must_use]
    pub const fn kind(mut self, kind: SpanKind) -> Self {
        self.kind = kind;
        self
    }
}

/// The instrument type determines which measurement method can use a definition.
macro_rules! instrument {
    ($kind:ident) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub struct $kind(pub(super) MetricDef);

        impl $kind {
            pub const fn new(
                name: &'static str,
                unit: &'static str,
                keys: &'static [&'static str],
            ) -> Self {
                Self(MetricDef::declared(MetricKind::$kind, name, unit, keys))
            }
        }
        impl From<$kind> for Declaration {
            fn from(def: $kind) -> Self {
                Self::Metric(def.0)
            }
        }
    };
}
instrument!(Counter);
instrument!(Histogram);
instrument!(Gauge);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Declaration {
    Trace(TraceDef),
    Span(SpanDef),
    Metric(MetricDef),
}

impl From<TraceDef> for Declaration {
    fn from(def: TraceDef) -> Self {
        Self::Trace(def)
    }
}
impl From<SpanDef> for Declaration {
    fn from(def: SpanDef) -> Self {
        Self::Span(def)
    }
}

impl Declaration {
    fn key(&self) -> (&'static str, &'static str) {
        match self {
            Self::Trace(def) => ("traces", def.root().name),
            Self::Span(def) => ("spans", def.name),
            Self::Metric(def) => ("metrics", def.name()),
        }
    }
}

pub(super) fn valid_path(path: &str) -> bool {
    path.split('.').all(|segment| {
        !segment.is_empty()
            && segment
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    })
}

#[derive(Default)]
pub struct Catalog(BTreeMap<(&'static str, &'static str), Declaration>);

impl Catalog {
    pub fn iter(&self) -> impl Iterator<Item = &Declaration> {
        self.0.values()
    }

    pub(super) fn register(&mut self, def: Declaration) -> Result<()> {
        let key = def.key();
        ensure!(valid_path(key.1), "invalid declaration name: {}", key.1);
        if let Declaration::Metric(metric) = &def {
            let keys = metric.dimension_keys();
            for (i, k) in keys.iter().enumerate() {
                ensure!(
                    valid_path(k) && !keys[..i].contains(k),
                    "invalid or duplicate metric dimension: {k}"
                );
            }
        }
        if let Some(previous) = self.0.get(&key) {
            ensure!(
                previous == &def,
                "conflicting declaration: {}.{}",
                key.0,
                key.1
            );
        } else {
            self.0.insert(key, def);
        }
        Ok(())
    }

    pub(super) fn check(&self, def: Declaration) -> Result<()> {
        let key = def.key();
        ensure!(
            self.0.get(&key) == Some(&def),
            "unregistered declaration: {}.{}",
            key.0,
            key.1
        );
        Ok(())
    }
}
