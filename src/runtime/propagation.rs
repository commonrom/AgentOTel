//! Context is owned by a request/stream. No global mutable client or connection.
use super::{ActiveSpan, SpanContext, SpanDef, Tracer, headers};
use http::{HeaderMap, HeaderValue};
use opentelemetry::{
    Context,
    propagation::{Extractor, Injector},
    trace::TraceContextExt,
};
use serde_json::{Value, json};
use std::sync::Arc;

use crate::identity;

/// Validated span identity and optional *local* session association. No exporter lease.
#[derive(Clone)]
pub struct RequestContext {
    pub(super) span: SpanContext,
    pub(super) session: Option<Arc<str>>,
}

impl RequestContext {
    pub(super) fn local(span: SpanContext) -> Self {
        Self {
            span,
            session: None,
        }
    }

    pub fn current() -> Option<Self> {
        Context::map_current(|cx| {
            let active = cx.span();
            let sc = active.span_context();
            if !sc.is_valid() {
                return None;
            }
            let session = cx
                .get::<Self>()
                .filter(|ctx| ctx.span == *sc)
                .and_then(|ctx| ctx.session.clone());
            Some(Self {
                span: sc.clone(),
                session,
            })
        })
    }

    pub fn parse(parent: &str, state: Option<&str>) -> Option<Self> {
        identity::parse_parent(parent, state).map(Self::local)
    }
    pub(super) fn extract(carrier: &dyn Extractor) -> Option<Self> {
        let parents = carrier.get_all(headers::TRACEPARENT)?;
        let [parent] = parents.as_slice() else {
            return None;
        };
        let states = carrier.get_all(headers::TRACESTATE).unwrap_or_default();
        if states.len() > 1 {
            return None;
        }
        Self::parse(parent, states.first().copied())
    }
    pub fn from_headers(map: &HeaderMap) -> Option<Self> {
        Self::extract(&HttpHeaders(map))
    }
    pub fn trace_id(&self) -> String {
        self.span.trace_id().to_string()
    }
    pub fn span_id(&self) -> String {
        self.span.span_id().to_string()
    }
    pub fn session_id(&self) -> Option<&str> {
        self.session.as_deref()
    }
    pub fn traceparent(&self) -> String {
        identity::traceparent(&self.span)
    }
    pub fn tracestate(&self) -> Option<String> {
        identity::tracestate(&self.span)
    }
    pub(super) fn inject(&self, carrier: &mut dyn Injector) {
        carrier.set(headers::TRACEPARENT, self.traceparent());
        if let Some(state) = self.tracestate() {
            carrier.set(headers::TRACESTATE, state);
        }
    }
    pub(super) fn scoped(&self) -> Context {
        Context::current()
            .with_remote_span_context(self.span.clone())
            .with_value(self.clone())
    }
    /// Value of the `metadata` field, not a complete SSE frame. Never includes session or journey.
    pub fn sse_metadata(&self) -> Value {
        let mut metadata = json!({headers::TRACEPARENT:self.traceparent()});
        if let Some(state) = self.tracestate() {
            metadata[headers::TRACESTATE] = Value::String(state);
        }
        metadata
    }
    /// Extract identity from a decoded SSE data object, not from arbitrary user text.
    pub fn from_event(event: &Value) -> Option<Self> {
        let meta = event
            .get("metadata")
            .or_else(|| event.pointer("/payload/metadata"))?;
        Self::parse(
            meta.get(headers::TRACEPARENT)?.as_str()?,
            meta.get(headers::TRACESTATE).and_then(Value::as_str),
        )
    }
}

pub(super) struct HttpHeaders<'a>(pub &'a HeaderMap);
impl Extractor for HttpHeaders<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        let mut values = self.0.get_all(key).iter();
        let first = values.next()?.to_str().ok()?;
        values.next().is_none().then_some(first)
    }
    fn keys(&self) -> Vec<&str> {
        self.0.keys().map(|name| name.as_str()).collect()
    }
    fn get_all(&self, key: &str) -> Option<Vec<&str>> {
        Some(
            self.0
                .get_all(key)
                .iter()
                .take(2)
                .map(|v| v.to_str().unwrap_or(""))
                .collect(),
        )
    }
}

impl ActiveSpan<'_> {
    /// Add the actual span as the parent of the next hop. Replaces stale trace headers only.
    pub fn inject_http(&self, map: &mut HeaderMap) -> Result<(), http::header::InvalidHeaderValue> {
        let ctx = self.context();
        let parent = HeaderValue::from_str(&ctx.traceparent())?;
        let state = ctx
            .tracestate()
            .map(|s| HeaderValue::from_str(&s))
            .transpose()?;
        let journey = HeaderValue::from_str(self.journey_id())?;
        map.insert(headers::TRACEPARENT, parent);
        map.insert(headers::JOURNEY_ID, journey);
        map.remove(headers::TRACESTATE);
        if let Some(state) = state {
            map.insert(headers::TRACESTATE, state);
        }
        Ok(())
    }
}

/// One cursor per logical request/stream. Clone to fork independent work: updates
/// require exclusive access and never overwrite another client's or stream's state.
#[derive(Default, Clone)]
pub struct RequestContextStore(Option<RequestContext>);

impl RequestContextStore {
    pub fn new(parent: RequestContext) -> Self {
        Self(Some(parent))
    }
    pub fn snapshot(&self) -> Option<RequestContext> {
        self.0.clone()
    }
    /// A temporary opt-in does not mutate the source store.
    pub fn scoped(&self, parent: RequestContext) -> Self {
        Self::new(parent)
    }
    pub fn should_propagate(&self) -> bool {
        self.0.is_some()
    }
    /// Use a fresh request header map. A disabled store adds no negotiation header.
    pub fn negotiate_sse(&self, map: &mut HeaderMap) {
        if self.should_propagate() {
            map.insert(headers::SSE_TRACE_CONTEXT, HeaderValue::from_static("1"));
        }
    }
    /// Reconnect under the last validated response/event, never a fabricated parent.
    pub fn begin_http<'t>(&self, tracer: &'t Tracer, operation: SpanDef) -> Option<ActiveSpan<'t>> {
        Some(tracer.client_from(operation, self.0.as_ref()?))
    }
    fn advance(&mut self, next: Option<RequestContext>) -> bool {
        let (Some(local), Some(remote)) = (self.0.as_mut(), next) else {
            return false;
        };
        if local.span.trace_id() != remote.span.trace_id() {
            return false;
        }
        local.span = remote.span;
        true
    }
    pub fn update_from_headers(&mut self, map: &HeaderMap) -> bool {
        self.advance(RequestContext::from_headers(map))
    }
    pub fn update_from_payload(&mut self, event: &Value) -> bool {
        self.advance(RequestContext::from_event(event))
    }
}
