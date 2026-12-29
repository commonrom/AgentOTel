//! Stable, transport-independent catalog and host compatibility floor.
use agent_otel::{metrics, spans, traces};
use std::collections::BTreeSet;

#[test]
fn baseline_declarations_keep_their_names_units_and_dimensions() {
    let mut names = BTreeSet::new();
    for metric in metrics::ALL {
        assert!(names.insert(metric.name()));
        assert!(!metric.unit().is_empty());
        assert!(
            metric
                .dimension_keys()
                .iter()
                .all(|key| !key.contains("id"))
        );
    }
    for (name, unit, dimensions) in [
        ("model.latency", "ms", &["model.tier", "streaming"][..]),
        ("model.tokens", "{token}", &["model.tier", "streaming"][..]),
        ("queue.depth", "{item}", &["queue.kind"][..]),
    ] {
        let metric = metrics::ALL.iter().find(|m| m.name() == name).unwrap();
        assert_eq!((metric.unit(), metric.dimension_keys()), (unit, dimensions));
    }
    assert_eq!(traces::AGENT_TURN.name(), "agent.turn");
    assert_eq!(spans::SDK_REQUEST.name(), "sdk.request");
    assert_eq!(spans::HANDLE_REQUEST.name(), "request.handle");
    for name in traces::ALL
        .iter()
        .map(|t| t.name())
        .chain(spans::ALL.iter().map(|s| s.name()))
    {
        assert!(names.insert(name));
    }
}

#[cfg(feature = "runtime")]
#[test]
fn idle_runtime_does_not_create_exporters_or_implicit_traces() -> anyhow::Result<()> {
    use agent_otel::{InitOptions, init};
    let runtime = init(
        InitOptions::builder()
            .without_env()
            .service_name("offline")
            .instance_id("one")
            .build(),
    )?;
    assert_eq!(runtime.service_name(), "offline");
    assert_eq!(runtime.instance_id(), "one");
    assert!(runtime.diagnostics().is_empty());
    runtime.log.info("startup");
    let root = runtime.trace.start(traces::AGENT_TURN);
    assert_eq!(root.parent_span_id(), None);
    root.end();
    assert_eq!(runtime.shutdown()?, Some(vec![]));
    Ok(())
}
