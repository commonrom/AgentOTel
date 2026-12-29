#![cfg(feature = "runtime")]
use agent_otel::{InitOptions, RequestContext, global, init, process_journey_id, spans, traces};

#[tokio::test]
async fn owned_operation_keeps_one_lease_and_restores_context() -> anyhow::Result<()> {
    let early = process_journey_id();
    let host = init(
        InitOptions::builder()
            .service_name("demo")
            .process_journey()
            .without_env()
            .build(),
    )?;
    assert_eq!(host.journey_id(), early);
    let root = global().unwrap().into_trace(traces::AGENT_TURN);
    let parent = root.context();
    let child = global().unwrap().into_span(spans::MODEL_CALL, &parent);
    assert_eq!(host.shutdown()?, None);
    root.end();
    let current_id = child.span_id();
    tokio::spawn(async move {
        child
            .context()
            .instrument(async {
                tokio::task::yield_now().await;
                assert_eq!(RequestContext::current().unwrap().span_id(), current_id);
            })
            .await;
        assert!(RequestContext::current().is_none());
        child.end();
    })
    .await?;
    assert!(global().is_none());
    let mut map = http::HeaderMap::new();
    map.insert("tracestate", "stale=value".parse()?);
    parent.apply_headers(&mut map)?;
    assert!(!map.contains_key("tracestate"));
    assert_eq!(
        RequestContext::from_headers(&map).unwrap().span_id(),
        parent.span_id()
    );
    assert!(
        RequestContext::parse(
            &format!("01-{}-extra,more", &parent.traceparent()[3..]),
            None
        )
        .is_none()
    );
    Ok(())
}

#[cfg(feature = "local")]
#[test]
fn external_segments_keep_records_whole() -> std::io::Result<()> {
    use agent_otel::storage::Segment;
    let tmp = tempfile::tempdir()?;
    let open = |name: &str| {
        let path = tmp.path().join(name);
        let file = std::fs::File::create_new(&path)?;
        Ok::<_, std::io::Error>((path, file))
    };
    let (path, file) = open("a")?;
    let mut current = Segment::new(path.clone(), file)?;
    current.append(b"first\n")?;
    assert!(
        current
            .append_rotating(b"large!!", 6, || unreachable!(), |_| unreachable!())
            .is_err()
    );
    assert!(
        current
            .append_rotating(b"ok\n", 6, || open("a"), |_| unreachable!())
            .is_err()
    );
    assert_eq!(current.path(), path);
    current.append_rotating(b"ok\n", 6, || open("b"), |p| assert!(p.ends_with("b")))?;
    current.flush()?;
    assert_eq!(std::fs::read(path)?, b"first\n");
    assert_eq!(std::fs::read(current.path())?, b"ok\n");
    Ok(())
}

#[cfg(feature = "directives")]
#[test]
fn typed_capture_keeps_precision_and_original_target() {
    use tracing_subscriber::prelude::*;
    let (send, recv) = std::sync::mpsc::channel();
    let listener = agent_otel::capture_layer(move |meta, data| {
        send.send((meta.target().to_owned(), data)).unwrap()
    });
    tracing::subscriber::with_default(tracing_subscriber::registry().with(listener), || {
        tracing::info!(target:"sample", total=u64::MAX, accepted=true, "ready");
    });
    let (source, event) = recv.try_recv().unwrap();
    assert_eq!(source, "sample");
    assert_eq!(event.message, "ready");
    assert_eq!(event.fields["total"], u64::MAX);
    assert_eq!(event.fields["accepted"], true);
    assert!(recv.try_recv().is_err());
}
