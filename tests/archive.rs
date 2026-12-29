#![cfg(feature = "local")]
use agent_otel::{Attributes, InitOptions, RequestContext, init, metrics, spans, traces};
use std::{io, sync::mpsc};

#[test]
fn archive_is_independent_bounded_and_never_uses_the_worker_context() -> anyhow::Result<()> {
    let options = || {
        InitOptions::builder()
            .service_name("demo")
            .process_journey()
            .without_env()
    };
    assert!(init(options().log_archive(0, |_| Ok(())).build()).is_err());
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("events.jsonl");
    let (tx, rx) = mpsc::channel();
    let host = init(
        options()
            .local_log(&file)
            .log_archive(16, move |entry| {
                assert!(RequestContext::current().is_none());
                let attributes = serde_json::to_value(entry.attributes)?;
                tx.send((
                    entry.level,
                    entry.message.to_owned(),
                    entry.trace_id,
                    entry.span_id,
                    entry.parent_span_id,
                    attributes,
                ))
                .unwrap();
                Ok(())
            })
            .build(),
    )?;
    assert!(init(options().log_archive(8, |_| Ok(())).build()).is_err());
    let root = host.trace.start_in_session(traces::AGENT_TURN, "one");
    let child = root.start_span(spans::MODEL_CALL);
    let parent = root.span_id();
    let trace = child.trace_id();
    let span = child.span_id();
    let journey = host.journey_id().to_owned();
    let context = child.context();
    child.in_scope(|| {
        host.log.info_with(
            "hello",
            Attributes::new()
                .with("api_key", "never-export")
                .with("size", 17_i64),
        );
        host.metric.counter(metrics::MODEL_REQUESTS, 1);
    });
    let mut cursor = agent_otel::RequestContextStore::new(context);
    assert!(
        cursor.update_from_payload(&serde_json::json!({"metadata":root.context().sse_metadata()}))
    );
    assert!(cursor.snapshot().unwrap().parent_span_id().is_none());
    child.end();
    root.end();
    host.log.debug("no parent");
    let stats = host.shutdown()?.unwrap();
    assert!(stats.contains(&("local-log", 1)) && stats.contains(&("log-archive", 2)));
    let (_, msg, t, s, p, attrs) = rx.recv()?;
    assert_eq!(
        (msg, t, s, p),
        ("hello".to_owned(), Some(trace), Some(span), Some(parent))
    );
    assert_eq!(attrs["api_key"], "[REDACTED]");
    assert_eq!(attrs["size"], 17);
    assert_eq!(attrs["session_id"], "one");
    assert_eq!(attrs["journey_id"], journey);
    let (_, _, t, s, p, _) = rx.recv()?;
    assert_eq!((t, s, p), (None, None, None));
    assert!(!std::fs::read_to_string(&file)?.contains("never-export"));
    let host = init(
        options()
            .local_log(&file)
            .log_archive(1, |_| Err(io::Error::other("unavailable")))
            .build(),
    )?;
    host.log.warn("independent");
    assert!(host.shutdown().is_err());
    assert_eq!(std::fs::read_to_string(&file)?.lines().count(), 2);
    Ok(())
}
