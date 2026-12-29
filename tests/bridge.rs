#![cfg(feature = "directives")]
use agent_otel::{InitOptions, init, traces};
use tracing_subscriber::prelude::*;

#[test]
fn bridge_filters_targets_preserves_types_and_does_not_hold_runtime_open() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let file = tmp.path().join("events.jsonl");
    let host = init(
        InitOptions::builder()
            .without_env()
            .service_name("demo")
            .local_log(&file)
            .build(),
    )?;
    assert!(host.log_layer("info").is_err());
    let subscriber = tracing_subscriber::registry()
        .with(host.log_layer("demo=info,demo::io=warn,reqwest=info")?);
    let guard = tracing::subscriber::set_default(subscriber);
    let root = host.trace.start_in_session(traces::AGENT_TURN, "session-1");
    root.in_scope(|| {
        tracing::info!(target:"demo::io","filtered");
        tracing::warn!(target:"unrelated","filtered");
        tracing::info!(target:"reqwest","no recursion");
        tracing::info!(target:"demo",ok=true,attempt=2,api_key="never-export","hello");
    });
    let id = root.span_id();
    root.end();
    assert_eq!(host.shutdown()?, Some(vec![("local-log", 1)]));
    tracing::warn!(target:"demo","no lease");
    drop(guard);
    let raw = std::fs::read_to_string(file)?;
    assert!(!raw.contains("never-export"));
    let line: serde_json::Value = serde_json::from_str(&raw)?;
    assert_eq!(line["message"], "hello");
    assert_eq!(line["span_id"], id);
    assert_eq!(line["attributes"]["ok"], true);
    assert_eq!(line["attributes"]["attempt"], 2);
    assert_eq!(line["attributes"]["session_id"], "session-1");
    Ok(())
}
