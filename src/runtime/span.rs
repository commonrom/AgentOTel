use super::{
    AttributeValue, Attributes, Logger, Operation, Record, RequestContext, Signal, SpanContext,
    SpanDef, SpanId, SpanKind, TraceDef, dispatcher::Dispatcher, now_ns,
};
use opentelemetry::{
    Context,
    propagation::{Extractor, Injector},
    trace::{FutureExt, TraceFlags},
};
use opentelemetry_sdk::trace::{IdGenerator, RandomIdGenerator};
use std::{mem, sync::Arc, time::Instant};

pub mod headers {
    pub const SSE_TRACE_CONTEXT: &str = "x-codeagent-trace-context";
    pub const JOURNEY_ID: &str = "x-codeagent-journey-id";
    pub const TRACEPARENT: &str = "traceparent";
    pub const TRACESTATE: &str = "tracestate";
}

// A detached operation pins the same runtime until it ends. Child guards still
// borrow the parent. Do not retain an Arc<Dispatcher> without a runtime lease.
enum Owner<'a> {
    Parent(&'a Tracer),
    Lease(super::ObservationGuard),
}

impl std::ops::Deref for Owner<'_> {
    type Target = Tracer;
    fn deref(&self) -> &Tracer {
        match self {
            Self::Parent(tracer) => tracer,
            Self::Lease(runtime) => &runtime.trace,
        }
    }
}

impl super::ObservationGuard {
    /// Consume this lease to let an operation cross a task or event-loop boundary.
    /// Drop still completes exactly once. Acquire the lease with `global()`.
    pub fn into_trace(self, trace: TraceDef) -> ActiveSpan<'static> {
        ActiveSpan::begin(
            Owner::Lease(self),
            Operation::Root(trace),
            SpanKind::Internal,
            None,
        )
    }

    /// Own the client operation across a request future or reconnect attempt.
    pub fn into_client(self, span: SpanDef, parent: &RequestContext) -> ActiveSpan<'static> {
        ActiveSpan::begin(
            Owner::Lease(self),
            Operation::Child(span),
            SpanKind::Client,
            Some(parent),
        )
    }

    /// Mirror a *local* span from the passive native tracer. Call at native start,
    /// then finish this lease at native end. Never allocate a second identity,
    /// export a remote parent as local work, or copy raw native attributes.
    #[cfg(feature = "native")]
    pub fn adopt_native(
        self,
        declaration: crate::native::Declaration,
        kind: SpanKind,
        local: &SpanContext,
        parent: Option<&SpanContext>,
    ) -> Option<ActiveSpan<'static>> {
        use crate::native::Declaration;
        if crate::native::has_custom_tracing()
            || !local.is_valid()
            || local.is_remote()
            || !local.is_sampled()
            || parent.is_some_and(|p| {
                !p.is_valid()
                    || p.trace_id() != local.trace_id()
                    || p.span_id() == local.span_id()
                    || !p.is_sampled()
            })
        {
            return None;
        }
        let operation = match declaration {
            Declaration::Trace(t) => Operation::Root(t),
            Declaration::Span(s) => Operation::Child(s),
        };
        Some(ActiveSpan::with_identity(
            Owner::Lease(self),
            operation,
            kind,
            RequestContext::local(local.clone()),
            parent.map(SpanContext::span_id),
        ))
    }

    /// Continue validated work without borrowing a task-local guard.
    pub fn into_span(self, span: SpanDef, parent: &RequestContext) -> ActiveSpan<'static> {
        ActiveSpan::begin(
            Owner::Lease(self),
            Operation::Child(span),
            SpanKind::Internal,
            Some(parent),
        )
    }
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

    /// A session is a local correlation field, not a parent span or a metric dimension.
    pub fn start_in_session(&self, trace: TraceDef, session_id: &str) -> ActiveSpan<'_> {
        let mut span = self.start(trace);
        span.set_session_id(session_id);
        span
    }
    /// Continue deferred work without keeping the original guard alive.
    pub fn start_from(&self, span: SpanDef, parent: &RequestContext) -> ActiveSpan<'_> {
        ActiveSpan::new(
            self,
            Operation::Child(span),
            SpanKind::Internal,
            Some(parent),
        )
    }
    pub(super) fn client_from(&self, span: SpanDef, parent: &RequestContext) -> ActiveSpan<'_> {
        ActiveSpan::new(self, Operation::Child(span), SpanKind::Client, Some(parent))
    }
    pub fn accept_http(&self, span: SpanDef, headers: &http::HeaderMap) -> ActiveSpan<'_> {
        self.accept(span, &super::propagation::HttpHeaders(headers))
    }
    /// Start a SERVER span. Absent/invalid remote context starts a new trace, never
    /// an unrelated local one. Supply headers only from a trusted transport.
    pub fn accept(&self, span: SpanDef, carrier: &dyn Extractor) -> ActiveSpan<'_> {
        let parent = RequestContext::extract(carrier);
        let mut server = ActiveSpan::new(
            self,
            Operation::Child(span),
            SpanKind::Server,
            parent.as_ref(),
        );
        if parent.is_some()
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

#[derive(Clone, Copy, Debug, Default)]
pub enum SpanStatus {
    #[default]
    Unset,
    Ok,
    Error,
}

#[must_use = "keep the guard alive for the duration of the operation"]
pub struct ActiveSpan<'a> {
    pub log: Logger,
    identity: RequestContext,
    links: Vec<SpanContext>,
    status: SpanStatus,
    tracer: Owner<'a>,
    operation: Operation,
    kind: SpanKind,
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
        parent: Option<&RequestContext>,
    ) -> Self {
        Self::begin(Owner::Parent(tracer), operation, kind, parent)
    }

    fn begin(
        tracer: Owner<'a>,
        operation: Operation,
        kind: SpanKind,
        parent: Option<&RequestContext>,
    ) -> Self {
        let session = parent.and_then(|ctx| ctx.session.clone());
        let parent = parent.map(|ctx| &ctx.span);
        let ids = RandomIdGenerator::default();
        let context = SpanContext::new(
            parent.map_or_else(|| ids.new_trace_id(), SpanContext::trace_id),
            ids.new_span_id(),
            parent.map_or(TraceFlags::SAMPLED, SpanContext::trace_flags),
            false,
            parent.map(|p| p.trace_state().clone()).unwrap_or_default(),
        );
        let identity = RequestContext {
            span: context,
            session,
            parent: None,
        };
        Self::with_identity(
            tracer,
            operation,
            kind,
            identity,
            parent.map(SpanContext::span_id),
        )
    }

    fn with_identity(
        tracer: Owner<'a>,
        operation: Operation,
        kind: SpanKind,
        mut identity: RequestContext,
        parent_id: Option<SpanId>,
    ) -> Self {
        identity.parent = parent_id;
        Self {
            log: Logger::new(tracer.dispatcher.clone(), Some(identity.clone())),
            identity,
            links: Vec::new(),
            status: SpanStatus::Unset,
            tracer,
            operation,
            kind,
            attributes: Attributes::new(),
            parent_id,
            time_ns: now_ns(),
            started: Instant::now(),
        }
    }

    /// Links express causal relationships without overriding the tree parent.
    pub fn add_link(&mut self, related: &RequestContext) -> bool {
        if self.links.len() >= 32 || self.links.contains(&related.span) {
            return false;
        }
        self.links.push(related.span.clone());
        true
    }
    pub fn set_status(&mut self, status: SpanStatus) {
        self.status = status;
    }
    pub fn context(&self) -> RequestContext {
        self.identity.clone()
    }
    pub fn journey_id(&self) -> &str {
        &self.tracer.dispatcher.journey_id
    }
    /// Attach an opaque business ID, inherited only by children and scoped logs.
    /// Blank, control-containing and oversized IDs are ignored.
    pub fn set_session_id(&mut self, id: &str) {
        if !id.trim().is_empty() && id.len() <= 128 && !id.chars().any(char::is_control) {
            self.identity.session = Some(Arc::from(id));
            self.log.context = Some(self.identity.clone());
        }
    }
    pub fn trace_id(&self) -> String {
        self.identity.trace_id()
    }
    pub fn span_id(&self) -> String {
        self.identity.span_id()
    }
    pub fn parent_span_id(&self) -> Option<String> {
        self.parent_id.map(|p| p.to_string())
    }

    pub fn set_attribute(&mut self, key: &str, value: impl Into<AttributeValue>) {
        self.attributes.insert(key, value);
    }

    fn scoped_context(&self) -> Context {
        self.identity.scoped()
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
        self.identity.inject(carrier);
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
            &self.tracer,
            Operation::Child(span),
            SpanKind::Internal,
            Some(&self.identity),
        )
    }

    pub fn start_span_with(&self, span: SpanDef, attributes: Attributes) -> ActiveSpan<'_> {
        let mut child = self.start_span(span);
        child.attributes = attributes;
        child
    }

    pub fn start_client(&self, span: SpanDef) -> ActiveSpan<'_> {
        ActiveSpan::new(
            &self.tracer,
            Operation::Child(span),
            SpanKind::Client,
            Some(&self.identity),
        )
    }
}

impl Drop for ActiveSpan<'_> {
    fn drop(&mut self) {
        if !self.identity.span.is_sampled() {
            return;
        }
        if let Some(session) = self.identity.session.clone() {
            self.attributes
                .insert_reserved("session_id", session.as_ref());
        }
        self.tracer.dispatcher.publish(Record {
            time_ns: self.time_ns,
            attributes: mem::take(&mut self.attributes),
            signal: Signal::Span {
                operation: self.operation,
                status: self.status,
                links: mem::take(&mut self.links),
                kind: self.kind.clone(),
                context: self.identity.span.clone(),
                parent_id: self.parent_id,
                duration_ns: self.started.elapsed().as_nanos() as u64,
            },
        });
    }
}
