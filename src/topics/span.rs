use super::{
    AttributeValue, Attributes, Logger, Metrics, Publisher, Signal, SpanContext, SpanDef, SpanId,
    TraceDef,
};
use crate::identity;
use anyhow::Result;
use std::{
    mem,
    ops::Deref,
    sync::Arc,
    time::{Instant, SystemTime},
};

pub struct Contexts(pub(super) Arc<Publisher>);

/// These fields have no dependency on a transport or metadata container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Propagation {
    pub traceparent: String,
    pub tracestate: Option<String>,
}

impl Contexts {
    /// Restore a trusted remote parent without starting or owning a span.
    /// Never fall back to another request when the parent is missing or invalid.
    pub fn init(&self, traceparent: &str, tracestate: Option<&str>) -> Option<Context> {
        Some(Context {
            publisher: self.0.clone(),
            identity: identity::parse_parent(traceparent, tracestate)?,
            trace: None,
        })
    }
}

/// A read-only parent. Cloning this cannot extend or end the original operation.
/// ```compile_fail
/// # fn invalid(snapshot: agent_otel::topics::Context) {
/// snapshot.end();
/// # }
/// ```
#[derive(Clone)]
pub struct Context {
    pub(super) publisher: Arc<Publisher>,
    pub(super) trace: Option<TraceDef>,
    identity: SpanContext,
}

impl Context {
    pub fn identity(&self) -> &SpanContext {
        &self.identity
    }
    pub fn propagation(&self) -> Propagation {
        Propagation {
            traceparent: identity::traceparent(&self.identity),
            tracestate: identity::tracestate(&self.identity),
        }
    }
    fn child(&self) -> SpanBuilder {
        SpanBuilder {
            publisher: self.publisher.clone(),
            trace: self.trace,
            parent: Some(self.identity.clone()),
            attrs: Attributes::new(),
        }
    }
    pub fn start(&self, def: SpanDef) -> Result<Span> {
        self.child().start(def)
    }
    pub fn attr(&self, key: &str, value: impl Into<AttributeValue>) -> SpanBuilder {
        self.child().attr(key, value)
    }
}

#[must_use = "start a span to publish the operation"]
pub struct SpanBuilder {
    publisher: Arc<Publisher>,
    trace: Option<TraceDef>,
    parent: Option<SpanContext>,
    attrs: Attributes,
}

impl SpanBuilder {
    pub(super) fn root(publisher: Arc<Publisher>, trace: TraceDef) -> Self {
        Self {
            publisher,
            trace: Some(trace),
            parent: None,
            attrs: Attributes::new(),
        }
    }
    pub fn attr(mut self, key: &str, value: impl Into<AttributeValue>) -> Self {
        self.attrs.insert(key.to_owned(), value.into());
        self
    }
    /// The builder is single-use. Errors are declaration errors, never delivery errors.
    /// ```compile_fail
    /// # use agent_otel::topics::{SpanBuilder, TraceDef};
    /// # fn invalid(builder: SpanBuilder) {
    /// builder.start(TraceDef::new("demo.run"));
    /// # }
    /// ```
    /// ```compile_fail
    /// # use agent_otel::topics::{SpanBuilder, SpanDef};
    /// # fn invalid(builder: SpanBuilder) {
    /// let first = builder.start(SpanDef::new("demo.first"));
    /// let second = builder.start(SpanDef::new("demo.second"));
    /// # }
    /// ```
    pub fn start(self, def: SpanDef) -> Result<Span> {
        if self.parent.is_none()
            && let Some(trace) = self.trace
        {
            self.publisher.catalog.check(trace.into())?;
        }
        self.publisher.catalog.check(def.clone().into())?;
        let context = Context {
            publisher: self.publisher,
            trace: self.trace,
            identity: identity::new_span(self.parent.as_ref()),
        };
        let (log, metric) = super::signals::handles(&context.publisher, Some(&context));
        Ok(Span {
            log,
            metric,
            context,
            def,
            parent_id: self.parent.as_ref().map(SpanContext::span_id),
            attrs: self.attrs,
            start: SystemTime::now(),
            timer: Instant::now(),
        })
    }
}

/// Unique owner of one local operation. Only the identity can be cloned.
#[must_use = "keep the span until its operation ends"]
pub struct Span {
    pub log: Logger,
    pub metric: Metrics,
    context: Context,
    def: SpanDef,
    parent_id: Option<SpanId>,
    attrs: Attributes,
    start: SystemTime,
    timer: Instant,
}

impl Deref for Span {
    type Target = Context;
    fn deref(&self) -> &Context {
        &self.context
    }
}

impl Span {
    pub fn context(&self) -> Context {
        self.context.clone()
    }
    pub fn set_attribute(&mut self, key: &str, value: impl Into<AttributeValue>) {
        self.attrs.insert(key.to_owned(), value.into());
    }
    /// ```compile_fail
    /// # fn invalid(span: agent_otel::topics::Span) {
    /// span.end();
    /// span.end();
    /// # }
    /// ```
    pub fn end(self) {
        drop(self);
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        self.context.publisher.publish(
            Some(&self.context),
            self.start,
            mem::take(&mut self.attrs),
            Signal::Span {
                definition: self.def.clone(),
                parent_id: self.parent_id,
                duration: self.timer.elapsed(),
            },
        );
    }
}
