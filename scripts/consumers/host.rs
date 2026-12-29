//! An application links a runtime-only SDK and owns the only file destination.
use agent_otel::{InitOptions, global, init, traces};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let host = init(
        InitOptions::builder()
            .without_env()
            .service_name("migration-host")
            .local_log("events.jsonl")
            .build(),
    )?;
    let lease = init(
        InitOptions::builder()
            .without_env()
            .service_name("migration-host")
            .local_log("duplicate.jsonl")
            .build(),
    )?;
    assert_eq!(lease.journey_id(), host.journey_id());
    let root = host.trace.start_in_session(traces::AGENT_TURN, "fixture");
    root.in_scope(|| example_sdk::send(host.journey_id()));
    root.end();
    assert!(lease.shutdown()?.is_none());
    assert_eq!(host.shutdown()?, Some(vec![("local-log", 1)]));
    assert!(global().is_none());
    Ok(())
}
