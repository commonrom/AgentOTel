#![cfg(feature = "local")]
use agent_otel::{Attributes, InitOptions, init, spans, traces};
use serde_json::{Value, json};
use std::fs;

#[tokio::test]
async fn local_formats_nested_scopes_async_isolation_and_last_drop() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("events.jsonl");
    let options = |path| {
        InitOptions::builder()
            .service_name("local")
            .local_log(path)
            .without_env()
            .build()
    };
    assert!(init(options(dir.path().join("invalid"))).is_err());
    let otel = init(options(path.clone()))?;
    let journey = otel.journey_id().to_owned();
    otel.log.debug("filtered");
    otel.log.info("startup");
    let first = otel.trace.start(traces::AGENT_TURN);
    let second = otel.trace.start(traces::AGENT_TURN);
    let child = first.start_span(spans::TOOL_CALL);
    first.in_scope(|| {
        child.in_scope(|| otel.log.warn("tool"));
        otel.log.info("after tool");
    });
    let task = async |label| {
        tokio::task::yield_now().await;
        otel.log.info(label);
    };
    tokio::join!(
        first.instrument(task("first")),
        second.instrument(task("second"))
    );
    otel.log.error_with(
        "outside",
        Attributes::new()
            .with("api-key", "not-for-export")
            .with("attempt", 2)
            .with("ratio", 0.75)
            .with("ok", true)
            .with("bad", f64::NAN)
            .with(" ", "empty"),
    );
    let ids = [first.span_id(), second.span_id(), child.span_id()];
    child
        .log
        .attr("attempt", 1)
        .attr("api-key", "not-for-export")
        .info("chained");
    drop(child);
    drop((first, second));
    drop(otel);
    let contents = fs::read_to_string(path)?;
    assert!(!contents.contains("not-for-export"));
    let logs: Vec<Value> = contents
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    assert_eq!(logs.len(), 7);
    for entry in &logs {
        assert_eq!(entry["attributes"]["journey_id"], journey);
        assert_eq!(entry["service"], "local");
        assert!(entry["timestamp"].as_str().unwrap().ends_with('Z'));
        match entry["message"].as_str().unwrap() {
            "startup" | "outside" => {
                assert!(entry.get("trace_id").is_none() && entry.get("span_id").is_none())
            }
            "first" | "after tool" => assert_eq!(entry["span_id"], ids[0]),
            "second" => assert_eq!(entry["span_id"], ids[1]),
            "tool" | "chained" => assert_eq!(entry["span_id"], ids[2]),
            unexpected => panic!("unexpected log: {unexpected}"),
        }
    }
    assert_eq!(
        logs[5]["attributes"],
        json!({"api-key":"[REDACTED]", "attempt":2, "ratio":0.75, "ok":true, "journey_id":journey})
    );
    assert_eq!(
        logs[6]["attributes"],
        json!({"api-key":"[REDACTED]", "attempt":1, "journey_id":journey})
    );
    for ext in ["txt", "log"] {
        let path = dir.path().join(format!("test.{ext}"));
        for _ in 0..2 {
            let otel = init(options(path.clone()))?;
            otel.log.warn("one\r\ntwo");
            assert_eq!(otel.shutdown()?, Some(vec![("local-log", 1)]));
        }
        let text = fs::read_to_string(path)?;
        assert_eq!(text.lines().count(), 2);
        assert!(
            text.lines()
                .all(|line| line.contains(r"one\r\ntwo") && line.contains("journey_id"))
        );
        assert_eq!(text.contains("[WARN]"), ext == "log");
    }
    Ok(())
}
