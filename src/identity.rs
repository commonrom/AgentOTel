//! Shared span identities and carrier-independent W3C codec. Never read ambient state.
use opentelemetry::trace::{SpanContext, SpanId, TraceFlags, TraceId, TraceState};
use opentelemetry_sdk::trace::{IdGenerator, RandomIdGenerator};
use std::collections::BTreeSet;

pub(crate) fn new_span(parent: Option<&SpanContext>) -> SpanContext {
    let ids = RandomIdGenerator::default();
    SpanContext::new(
        parent.map_or_else(|| ids.new_trace_id(), SpanContext::trace_id),
        ids.new_span_id(),
        parent.map_or(TraceFlags::SAMPLED, SpanContext::trace_flags),
        false,
        parent.map(|p| p.trace_state().clone()).unwrap_or_default(),
    )
}

pub(crate) fn traceparent(span: &SpanContext) -> String {
    format!(
        "00-{}-{}-{:02x}",
        span.trace_id(),
        span.span_id(),
        span.trace_flags().to_u8()
    )
}

pub(crate) fn tracestate(span: &SpanContext) -> Option<String> {
    let state = span.trace_state().header();
    (!state.is_empty()).then_some(state)
}

// The SDK's generic propagator accepts some short IDs and masks flags other
// than sampled. Enforce field widths and keep all eight bits on round trips.
pub(crate) fn parse_parent(raw: &str, state: Option<&str>) -> Option<SpanContext> {
    let raw = raw.trim_matches([' ', '\t']);
    if !(55..=512).contains(&raw.len()) || !raw.bytes().all(|c| c.is_ascii_graphic()) {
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
