#![cfg(feature = "runtime")]
use agent_otel::{InitOptions, global, headers, init, spans, traces};
use std::collections::HashMap;

fn options(name: &str) -> InitOptions {
    InitOptions::builder()
        .service_name(name)
        .without_env()
        .build()
}

#[test]
fn process_lease_and_per_request_context_are_independent() -> anyhow::Result<()> {
    assert!(global().is_none());
    assert!(init(options(" ")).is_err());
    let host = init(options("first"))?;
    let client = init(options("first"))?;
    let journey = host.journey_id().to_owned();
    assert_eq!(journey, global().unwrap().journey_id());
    assert_eq!(journey, client.journey_id());
    assert!(init(options("other")).is_err());
    assert!(host.shutdown()?.is_none());
    let turn = client.trace.start(traces::AGENT_TURN);
    let other = client.trace.start(traces::AGENT_TURN);
    assert_ne!(turn.trace_id(), other.trace_id());
    let request = turn.start_client(spans::SDK_REQUEST);
    let mut carrier = HashMap::new();
    request.inject(&mut carrier);
    assert_eq!(carrier[headers::JOURNEY_ID], journey);
    assert_eq!(
        carrier[headers::TRACEPARENT],
        format!("00-{}-{}-01", turn.trace_id(), request.span_id())
    );
    carrier.insert(headers::TRACESTATE.into(), "vendor=example".into());
    let server = client.trace.accept(spans::HANDLE_REQUEST, &carrier);
    assert_eq!(server.trace_id(), turn.trace_id());
    assert_eq!(server.parent_span_id(), Some(request.span_id()));
    let mut response = HashMap::new();
    server.inject(&mut response);
    assert_eq!(response[headers::TRACESTATE], "vendor=example");
    carrier.insert(headers::TRACEPARENT.into(), "invalid".into());
    other.in_scope(|| {
        let fresh = client.trace.accept(spans::HANDLE_REQUEST, &carrier);
        assert_eq!(fresh.parent_span_id(), None);
        assert_ne!(fresh.trace_id(), other.trace_id());
    });
    drop((server, request));
    drop((other, turn));
    drop(client);
    assert!(global().is_none());
    let restarted = init(options("first"))?;
    assert_ne!(restarted.journey_id(), journey);
    let barrier = std::sync::Barrier::new(9);
    let last = std::thread::scope(|scope| {
        let leases: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    let guard = init(options("first")).unwrap();
                    assert_eq!(guard.journey_id(), global().unwrap().journey_id());
                    barrier.wait();
                    guard.shutdown().unwrap().is_some()
                })
            })
            .collect();
        barrier.wait();
        let is_last = restarted.shutdown().unwrap().is_some();
        usize::from(is_last)
            + leases
                .into_iter()
                .map(|j| usize::from(j.join().unwrap()))
                .sum::<usize>()
    });
    assert_eq!(last, 1);
    assert!(global().is_none());
    Ok(())
}
