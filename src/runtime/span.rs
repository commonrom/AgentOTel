use super::{
    AttributeValue, Attributes, Logger, Operation, Record, Signal, SpanContext, SpanDef, SpanId,
    SpanKind, TraceDef, dispatcher::Dispatcher, now_ns,
};
use opentelemetry::{
    Context,
    propagation::{Extractor, Injector, TextMapPropagator},
    trace::{FutureExt, TraceContextExt, TraceFlags},
};
use opentelemetry_sdk::{
    propagation::TraceContextPropagator,
    trace::{IdGenerator, RandomIdGenerator},
};
use std::{mem, sync::Arc, time::Instant};

pub mod headers {
    pub const JOURNEY_ID: &str = "x-codeagent-journey-id";
    pub const TRACEPARENT: &str = "traceparent";
    pub const TRACESTATE: &str = "tracestate";
}

pub(super) fn current() -> Option<SpanContext> {
    Context::map_current(|cx| {
        let span = cx.span();
        let sc = span.span_context();
        sc.is_valid().then(|| sc.clone())
    })
}

pub struct Tracer {
    pub(super) dispatcher: Arc<Dispatcher>,
}

impl Tracer {
    /// Start an independent trace even if another one is currently active.
    /// ```compile_fail
    /// # fn example(otel: &agent_otel::AgentOTel) {
    /// let trace = otel.trace.start("undeclared.trace");
    /// # }
    /// ```
    pub fn start(&self, trace: TraceDef) -> ActiveSpan<'_> {
        ActiveSpan::new(self, Operation::Root(trace), SpanKind::Internal, None)
    }

    /// Start a root with attributes, without changing the thread's current context.
    pub fn start_with(&self, trace: TraceDef, attributes: Attributes) -> ActiveSpan<'_> {
        let mut root = self.start(trace);
        root.attributes = attributes;
        root
    }

    /// Start a SERVER span. Absent/invalid remote context starts a new trace, never
    /// an unrelated local one. Supply headers only from a trusted transport.
    pub fn accept(&self, span: SpanDef, carrier: &dyn Extractor) -> ActiveSpan<'_> {
        let cx = TraceContextPropagator::new().extract_with_context(&Context::new(), carrier);
        let parent = cx.span();
        let sc = parent.span_context();
        let mut server = ActiveSpan::new(
            self,
            Operation::Child(span),
            SpanKind::Server,
            sc.is_valid().then_some(sc),
        );
        if sc.is_valid()
            && let Some(id) = carrier.get(headers::JOURNEY_ID)
            && id.len() <= 64
            && !id.is_empty()
            && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        {
            server.set_attribute("client.journey_id", id);
        }
        server
    }
}

#[must_use = "keep the guard alive for the duration of the operation"]
pub struct ActiveSpan<'a> {
    pub log: Logger,
    tracer: &'a Tracer,
    operation: Operation,
    kind: SpanKind,
    context: SpanContext,
    attributes: Attributes,
    parent_id: Option<SpanId>,
    time_ns: u64,
    started: Instant,
}

impl<'a> ActiveSpan<'a> {
    fn new(
        tracer: &'a Tracer,
        operation: Operation,
        kind: SpanKind,
        parent: Option<&SpanContext>,
    ) -> Self {
        let ids = RandomIdGenerator::default();
        let context = SpanContext::new(
            parent.map_or_else(|| ids.new_trace_id(), SpanContext::trace_id),
            ids.new_span_id(),
            parent.map_or(TraceFlags::SAMPLED, SpanContext::trace_flags),
            false,
            parent.map(|p| p.trace_state().clone()).unwrap_or_default(),
        );
        Self {
            log: Logger::new(tracer.dispatcher.clone(), Some(context.clone())),
            tracer,
            operation,
            kind,
            context,
            attributes: Attributes::new(),
            parent_id: parent.map(SpanContext::span_id),
            time_ns: now_ns(),
            started: Instant::now(),
        }
    }

    pub fn trace_id(&self) -> String {
        self.context.trace_id().to_string()
    }
    pub fn span_id(&self) -> String {
        self.context.span_id().to_string()
    }
    pub fn parent_span_id(&self) -> Option<String> {
        self.parent_id.map(|p| p.to_string())
    }

    pub fn set_attribute(&mut self, key: &str, value: impl Into<AttributeValue>) {
        self.attributes.insert(key, value);
    }

    fn scoped_context(&self) -> Context {
        Context::current().with_remote_span_context(self.context.clone())
    }

    /// Scope synchronous code only. For asynchronous work use `instrument` instead.
    pub fn in_scope<R>(&self, run: impl FnOnce() -> R) -> R {
        let _scope = self.scoped_context().attach();
        run()
    }

    /// Reattach for each poll and restore the previous context at each suspension.
    pub fn instrument<'b, F>(&'b self, future: F) -> impl Future<Output = F::Output> + 'b
    where
        F: Future + 'b,
    {
        future.with_context(self.scoped_context())
    }

    /// Write W3C trace context and the local journey to a fresh per-request carrier.
    pub fn inject(&self, carrier: &mut dyn Injector) {
        TraceContextPropagator::new().inject_context(&self.scoped_context(), carrier);
        carrier.set(
            headers::JOURNEY_ID,
            self.tracer.dispatcher.journey_id.clone(),
        );
    }

    /// Consume the guard early. Drop is the only completion path.
    pub fn end(self) {
        drop(self);
    }

    /// Children borrow the parent so they cannot outlive it.
    /// ```compile_fail
    /// # fn example(trace: &agent_otel::ActiveSpan<'_>) {
    /// let child = trace.start_span("undeclared.span");
    /// # }
    /// ```
    /// ```compile_fail
    /// # fn example(trace: &agent_otel::ActiveSpan<'_>) {
    /// let child = trace.start_span(agent_otel::traces::AGENT_TURN);
    /// # }
    /// ```
    pub fn start_span(&self, span: SpanDef) -> ActiveSpan<'_> {
        ActiveSpan::new(
            self.tracer,
            Operation::Child(span),
            SpanKind::Internal,
            Some(&self.context),
        )
    }

    pub fn start_span_with(&self, span: SpanDef, attributes: Attributes) -> ActiveSpan<'_> {
        let mut child = self.start_span(span);
        child.attributes = attributes;
        child
    }

    pub fn start_client(&self, span: SpanDef) -> ActiveSpan<'_> {
        ActiveSpan::new(
            self.tracer,
            Operation::Child(span),
            SpanKind::Client,
            Some(&self.context),
        )
    }
}

impl Drop for ActiveSpan<'_> {
    fn drop(&mut self) {
        if !self.context.is_sampled() {
            return;
        }
        self.tracer.dispatcher.publish(Record {
            time_ns: self.time_ns,
            attributes: mem::take(&mut self.attributes),
            signal: Signal::Span {
                operation: self.operation,
                kind: self.kind.clone(),
                context: self.context.clone(),
                parent_id: self.parent_id,
                duration_ns: self.started.elapsed().as_nanos() as u64,
            },
        });
    }
}
