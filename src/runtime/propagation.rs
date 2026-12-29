//! Context is owned by a request/stream. No global mutable client or connection.
use super::{ActiveSpan, SpanContext, SpanDef, SpanId, Tracer, headers};
use http::{HeaderMap, HeaderValue};
use opentelemetry::{
    Context,
    propagation::{Extractor, Injector},
    trace::{TraceContextExt, TraceFlags, TraceId, TraceState},
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};

// The SDK's generic propagator accepts some short IDs and masks flags other
// than sampled. Enforce field widths and keep all eight bits on round trips.
fn parse_parent(raw: &str, state: Option<&str>) -> Option<SpanContext> {
    let raw = raw.trim_matches([' ', '\t']);
    if raw.contains(',')
        || !(55..=512).contains(&raw.len())
        || !raw.bytes().all(|c| c.is_ascii_graphic())
    {
        return None;
    }
    let mut fields = raw.splitn(5, '-');
    let mut field = |width| {
        fields.next().filter(|v| {
            v.len() == width
                && v.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
    };
    let version = field(2)?;
    let trace = TraceId::from_hex(field(32)?).ok()?;
    let parent = SpanId::from_hex(field(16)?).ok()?;
    let flags = TraceFlags::new(u8::from_str_radix(field(2)?, 16).ok()?);
    if version == "ff"
        || fields
            .next()
            .is_some_and(|tail| version == "00" || tail.is_empty())
    {
        return None;
    }
    let sc = SpanContext::new(
        trace,
        parent,
        flags,
        true,
        state.and_then(parse_state).unwrap_or_default(),
    );
    sc.is_valid().then_some(sc)
}

fn parse_state(raw: &str) -> Option<TraceState> {
    if raw.len() > 512 || !raw.bytes().all(|b| b == b'\t' || (32..=126).contains(&b)) {
        return None;
    }
    let mut seen = BTreeSet::new();
    let mut entries = Vec::new();
    for member in raw.split(',').map(str::trim).filter(|m| !m.is_empty()) {
        let (key, value) = member.split_once('=')?;
        let (key, value) = (key.trim_end(), value.trim_start());
        let valid_key = match key.split_once('@') {
            Some((tenant, system)) => {
                !tenant.is_empty()
                    && tenant.len() <= 241
                    && system.len() <= 14
                    && system.starts_with(|c: char| c.is_ascii_lowercase())
            }
            None => key.starts_with(|c: char| c.is_ascii_lowercase()),
        };
        if !valid_key
            || !seen.insert(key)
            || seen.len() > 32
            || value.is_empty()
            || value.contains('\t')
        {
            return None;
        }
        entries.push((key, value));
    }
    TraceState::from_key_value(entries).ok()
}

/// Validated span identity and optional *local* session association. No exporter lease.
#[derive(Clone)]
pub struct RequestContext {
    pub(super) span: SpanContext,
    pub(super) session: Option<Arc<str>>,
    pub(super) parent: Option<SpanId>,
}

impl RequestContext {
    pub(super) fn local(span: SpanContext) -> Self {
        Self {
            span,
            session: None,
            parent: None,
        }
    }

    pub fn current() -> Option<Self> {
        Context::map_current(|cx| {
            let active = cx.span();
            let sc = active.span_context();
            if !sc.is_valid() {
                return None;
            }
            Some(
                cx.get::<Self>()
                    .filter(|ctx| ctx.span == *sc)
                    .cloned()
                    .unwrap_or_else(|| Self::local(sc.clone())),
            )
        })
    }

    /// Re-enter a validated context without creating a synthetic child or a lease.
    pub fn in_scope<R>(&self, f: impl FnOnce() -> R) -> R {
        let _entered = self.scoped().attach();
        f()
    }
    /// Attach only while polling the supplied future, never across a suspension.
    pub fn instrument<F: Future>(&self, future: F) -> impl Future<Output = F::Output> + use<F> {
        use opentelemetry::trace::FutureExt;
        future.with_context(self.scoped())
    }
    /// Reuse a native library's validated parent, including its sampling flags.
    pub fn span_context(&self) -> &SpanContext {
        &self.span
    }
    /// Forward only W3C fields. A journey is process-owned and not learned from a peer.
    pub fn apply_headers(
        &self,
        headers: &mut HeaderMap,
    ) -> Result<(), http::header::InvalidHeaderValue> {
        let parent = HeaderValue::from_str(&self.traceparent())?;
        let state = self
            .tracestate()
            .map(|s| HeaderValue::from_str(&s))
            .transpose()?;
        headers.insert(headers::TRACEPARENT, parent);
        headers.remove(headers::TRACESTATE);
        if let Some(value) = state {
            headers.insert(headers::TRACESTATE, value);
        }
        Ok(())
    }
    pub fn parse(parent: &str, state: Option<&str>) -> Option<Self> {
        parse_parent(parent, state).map(Self::local)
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
    /// Only known for an actual local scope. Never inferred from the wire.
    pub fn parent_span_id(&self) -> Option<String> {
        self.parent.map(|id| id.to_string())
    }
    pub fn session_id(&self) -> Option<&str> {
        self.session.as_deref()
    }
    pub fn traceparent(&self) -> String {
        format!(
            "00-{}-{}-{:02x}",
            self.span.trace_id(),
            self.span.span_id(),
            self.span.trace_flags().to_u8()
        )
    }
    pub fn tracestate(&self) -> Option<String> {
        let state = self.span.trace_state().header();
        (!state.is_empty()).then_some(state)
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
        let journey = HeaderValue::from_str(self.journey_id())?;
        self.context().apply_headers(map)?;
        map.insert(headers::JOURNEY_ID, journey);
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
        local.parent = None;
        true
    }
    pub fn update_from_headers(&mut self, map: &HeaderMap) -> bool {
        self.advance(RequestContext::from_headers(map))
    }
    pub fn update_from_payload(&mut self, event: &Value) -> bool {
        self.advance(RequestContext::from_event(event))
    }
}
