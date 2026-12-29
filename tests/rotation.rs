#![cfg(feature = "local")]
use agent_otel::{Attributes, Delivery, InitOptions, init};
use serde_json::Value;
use std::fs;

#[test]
fn retention_limits_and_redaction_apply_before_file_delivery() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("output.jsonl");
    let options = |limits| {
        InitOptions::builder()
            .without_env()
            .service_name("safe")
            .local_log(&path)
            .delivery(limits)
            .build()
    };
    assert!(
        init(options(Delivery {
            queue_capacity: 0,
            ..Delivery::default()
        }))
        .is_err()
    );
    assert!(
        init(options(Delivery {
            keep_files: 0,
            ..Delivery::default()
        }))
        .is_err()
    );
    let host = init(options(Delivery {
        rotate_bytes: 1,
        keep_files: 2,
        ..Delivery::default()
    }))?;
    for i in 0..10 {
        let attrs = Attributes::new()
            .with("i", i)
            .with("accessToken", "sensitive-sample")
            .with("details", "Bearer sensitive-sample");
        host.log
            .error_with("failed password=sensitive-sample", attrs);
    }
    assert_eq!(host.shutdown()?, Some(vec![("local-log", 10)]));
    assert_eq!(tmp.path().read_dir()?.count(), 3);
    for (name, i) in [
        ("output.jsonl", 9),
        ("output.jsonl.1", 8),
        ("output.jsonl.2", 7),
    ] {
        let file = tmp.path().join(name);
        let line = fs::read_to_string(&file)?;
        assert!(!line.contains("sensitive-sample"));
        let event: Value = serde_json::from_str(&line)?;
        assert_eq!(event["attributes"]["i"], i);
        assert_eq!(event["attributes"]["accessToken"], "[REDACTED]");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(file.metadata()?.permissions().mode() & 0o077, 0);
        }
    }
    let mut fields = Attributes::new().with("huge", "界".repeat(5000));
    for n in 0..100 {
        fields.insert(&format!("key-{n}"), n);
    }
    assert_eq!(fields.iter().count(), 48);
    let host = init(options(Delivery::default()))?;
    host.log.warn_with("界".repeat(5000), fields);
    host.shutdown()?;
    let raw = fs::read_to_string(&path)?;
    let last: Value = serde_json::from_str(raw.lines().last().unwrap())?;
    assert!(last["attributes"]["journey_id"].is_string());
    assert!(last["attributes"]["huge"].as_str().unwrap().len() <= 1024);
    assert!(last["message"].as_str().unwrap().len() <= 8192);
    Ok(())
}
