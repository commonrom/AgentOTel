#![cfg(feature = "runtime")]
use agent_otel::{InitOptions, RequestContext, RequestContextStore, headers, init, spans, traces};
use http::{HeaderMap, HeaderValue};
use serde_json::json;

#[test]
fn bad_parent_is_rejected_but_bad_state_is_dropped_independently() {
    let valid = "00-11111111111111111111111111111111-2222222222222222-03";
    for invalid in [
        "".to_owned(),
        valid.replacen("00-", "ff-", 1),
        valid.replace('2', "0"),
        valid.replace('1', "A"),
        valid[1..].into(),
        format!("{valid}-extra"),
        valid.replacen('1', "", 1),
        format!("{valid}\n"),
    ] {
        assert!(RequestContext::parse(&invalid, None).is_none());
    }
    let future = format!("{}-opaque", valid.replacen("00-", "05-", 1));
    let ctx = RequestContext::parse(&future, Some(" a=first, ,9@vendor=second")).unwrap();
    assert_eq!(ctx.traceparent(), valid);
    assert_eq!(ctx.tracestate().unwrap(), "a=first,9@vendor=second");
    for invalid in [
        "a=1,a=2",
        "1abc=bad",
        "v=",
        "v=1\r\nheader:injected",
        "x=bad=value",
        "1@2=x",
    ] {
        let ctx = RequestContext::parse(valid, Some(invalid)).unwrap();
        assert_eq!(ctx.tracestate(), None);
    }
    let mut map = HeaderMap::new();
    map.append(headers::TRACEPARENT, HeaderValue::from_static(valid));
    map.append(headers::TRACEPARENT, HeaderValue::from_static(valid));
    assert!(RequestContext::from_headers(&map).is_none());
}

#[tokio::test]
async fn sessions_are_not_parents_and_temporary_scopes_never_enable_other_clients()
-> anyhow::Result<()> {
    let host = init(
        InitOptions::builder()
            .service_name("scopes")
            .without_env()
            .build(),
    )?;
    let disabled = RequestContextStore::default();
    let mut outgoing = HeaderMap::new();
    disabled.negotiate_sse(&mut outgoing);
    assert!(outgoing.is_empty());
    assert!(
        disabled
            .begin_http(&host.trace, spans::SDK_REQUEST)
            .is_none()
    );
    let a = host
        .trace
        .start_in_session(traces::AGENT_TURN, "same-session");
    let b = host
        .trace
        .start_in_session(traces::AGENT_TURN, "same-session");
    assert_ne!(a.trace_id(), b.trace_id());
    assert!(a.parent_span_id().is_none() && b.parent_span_id().is_none());
    let mut stream = disabled.scoped(a.context());
    let other = stream.clone();
    let call = stream.begin_http(&host.trace, spans::SDK_REQUEST).unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(headers::TRACESTATE, HeaderValue::from_static("stale=state"));
    call.inject_http(&mut headers)?;
    assert!(headers.get(headers::TRACESTATE).is_none());
    assert!(!stream.update_from_payload(&json!({"metadata":b.context().sse_metadata()})));
    assert!(!stream.update_from_payload(&json!({"metadata":{"traceparent":"bogus"}})));
    assert!(
        stream.update_from_payload(&json!({"payload":{"metadata":call.context().sse_metadata()}}))
    );
    assert_eq!(other.snapshot().unwrap().span_id(), a.span_id());
    assert_eq!(stream.snapshot().unwrap().span_id(), call.span_id());
    assert!(!disabled.should_propagate());
    let verify = async |expected: String| {
        for _ in 0..50 {
            tokio::task::yield_now().await;
            let current = RequestContext::current().unwrap();
            assert_eq!(current.session_id(), Some("same-session"));
            assert_eq!(current.trace_id(), expected);
        }
    };
    tokio::join!(
        call.instrument(verify(a.trace_id())),
        b.instrument(verify(b.trace_id()))
    );
    assert!(RequestContext::current().is_none());
    let deferred = call.context();
    call.end();
    a.end();
    let child = host.trace.start_from(spans::TOOL_CALL, &deferred);
    assert_eq!(child.parent_span_id(), Some(deferred.span_id()));
    assert_eq!(child.context().session_id(), Some("same-session"));
    Ok(())
}
