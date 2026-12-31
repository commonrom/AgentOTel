#![cfg(feature = "otlp")]
use agent_otel::{
    Attributes, InitOptions, ModelDims, ModelTier, headers, init, metrics, spans, traces,
};
use anyhow::{Result, anyhow};
use opentelemetry_proto::tonic::{
    collector::{
        logs::v1::ExportLogsServiceRequest, metrics::v1::ExportMetricsServiceRequest,
        trace::v1::ExportTraceServiceRequest,
    },
    common::v1::{KeyValue, any_value::Value},
    metrics::v1::{AggregationTemporality, metric, number_data_point},
    trace::v1::span::SpanKind,
};
use prost::Message;
use std::{collections::HashMap, process::Command, sync::Arc, thread};
use tiny_http::{Response, Server};

// A fresh subprocess for each environment. Never mutate environment variables under other tests.
fn child(case: &str) -> Result<Command> {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.args(["--exact", "host", "--nocapture"])
        .env_clear()
        .env("TEST_CASE", case)
        .env("CODEAGENT_OTEL_BATCH_SIZE", "1")
        .env("CODEAGENT_OTEL_ENABLED", "true");
    Ok(cmd)
}

#[tokio::test]
async fn host() -> Result<()> {
    let Ok(case) = std::env::var("TEST_CASE") else {
        return Ok(());
    };
    let result = init(
        InitOptions::builder()
            .service_name("host")
            .instance_id("node")
            .build(),
    );
    if case == "bad" {
        let message = result
            .err()
            .expect("configuration was accepted")
            .to_string();
        assert!(!message.contains("do-not-print"));
        return Ok(());
    }
    let otel = result?;
    assert_eq!(otel.service_name(), "env-host");
    use agent_otel::{Item, Level};
    let preview = |item| otel.subscribers_for(item, &Attributes::new());
    if case == "all" {
        assert_eq!(
            preview(Item::Metric(metrics::MODEL_TOKENS.descriptor())),
            ["otlp", "model-metrics"]
        );
        assert_eq!(
            preview(Item::Metric(metrics::QUEUE_DEPTH.descriptor())),
            ["otlp"]
        );
        assert_eq!(preview(Item::Trace(traces::AGENT_TURN)), ["otlp"]);
        assert_eq!(preview(Item::Span(spans::MODEL_CALL)), ["otlp"]);
        assert_eq!(
            preview(Item::Log {
                level: Level::Debug,
                message: "x"
            }),
            ["otlp"]
        );
        #[cfg(feature = "local")]
        assert_eq!(
            preview(Item::Log {
                level: Level::Warn,
                message: "x"
            }),
            ["otlp", "local-log"]
        );
    } else {
        assert!(preview(Item::Trace(traces::AGENT_TURN)).is_empty());
        assert!(preview(Item::Metric(metrics::QUEUE_DEPTH.descriptor())).is_empty());
    }
    assert!(
        otel.diagnostics()
            .iter()
            .all(|d| d.delivered == 0 && d.failed == 0 && d.dropped == 0)
    );
    let carrier: HashMap<_, _> = [
        (
            headers::TRACEPARENT.into(),
            "00-11111111111111111111111111111111-2222222222222222-01".into(),
        ),
        (headers::TRACESTATE.into(), "vendor=state".into()),
        (headers::JOURNEY_ID.into(), "client-journey".into()),
    ]
    .into();
    let mut operation = otel.trace.accept(spans::HANDLE_REQUEST, &carrier);
    operation.set_attribute("ok", true);
    operation.in_scope(|| {
        otel.log
            .info_with("done", Attributes::new().with("items", 2))
    });
    let previous = operation.context();
    operation.end();
    otel.log.debug("outside");
    let mut turn = otel.trace.start_with(
        traces::AGENT_TURN,
        Attributes::new().with("turn.result", "ok"),
    );
    turn.set_session_id("demo");
    turn.set_status(agent_otel::SpanStatus::Error);
    assert!(turn.add_link(&previous));
    assert!(!turn.add_link(&previous));
    let call = turn.start_client(spans::SDK_REQUEST);
    call.end();
    turn.end();
    let dims = ModelDims {
        tier: ModelTier::Fast,
        streaming: true,
    };
    otel.metric.gauge_with(metrics::MODEL_LATENCY, 120, dims);
    otel.metric.gauge_with(metrics::MODEL_TOKENS, 21, dims);
    otel.metric.gauge(metrics::QUEUE_DEPTH, 7);
    otel.metric.counter_with(metrics::MODEL_REQUESTS, 4, dims);
    otel.metric.counter_with(metrics::MODEL_REQUESTS, 3, dims);
    otel.metric
        .histogram_with(metrics::MODEL_DURATION, 5., dims);
    otel.metric
        .histogram_with(metrics::MODEL_DURATION, 6., dims);
    // A non-recording parent still propagates its identity, not sampled spans.
    let mut unsampled = carrier.clone();
    unsampled.insert(
        headers::TRACEPARENT.to_owned(),
        "00-11111111111111111111111111111111-2222222222222222-00".to_owned(),
    );
    let parent = otel.trace.accept(spans::HANDLE_REQUEST, &unsampled);
    let child = parent.start_span(spans::TOOL_CALL);
    assert!(child.context().traceparent().ends_with("-00"));
    child.end();
    parent.end();
    let counts = otel.shutdown()?.unwrap();
    match case.as_str() {
        "all" => {
            assert!(counts.contains(&("otlp", 12)) && counts.contains(&("model-metrics", 2)));
            #[cfg(feature = "local")]
            assert!(counts.contains(&("local-log", 1)));
        }
        "logs" => assert_eq!(counts, [("otlp", 2)]),
        _ => panic!("unknown case"),
    }
    Ok(())
}

fn text<'a>(attrs: &'a [KeyValue], key: &str) -> &'a str {
    let field = attrs.iter().find(|a| a.key == key).unwrap();
    let Some(Value::StringValue(value)) = field.value.as_ref().unwrap().value.as_ref() else {
        panic!("expected string")
    };
    value
}

/// A host subscriber hands off the event. Only the test host owns the OTLP transport.
#[cfg(feature = "topics")]
#[test]
fn topics_client_identity_survives_otlp_http() -> Result<()> {
    use agent_otel::topics::{
        Builder, Filter, Record, TraceDef,
        semconv::{self, CONVERSATION_ID, SessionSource},
    };
    use opentelemetry_proto::{
        tonic::{
            logs::v1::{LogRecord, ResourceLogs, ScopeLogs},
            resource::v1::Resource,
        },
        transform::common::tonic::Attributes as ProtoAttrs,
    };
    use std::{sync::mpsc, time::Duration};

    let (tx, rx) = mpsc::channel();
    let mut b = Builder::new("demo");
    const RUN: TraceDef = TraceDef::new("demo.run");
    b.register(RUN)?;
    b.subscribe("logs", Filter::all(), move |r: Arc<Record>| {
        tx.send(r).unwrap();
    })?;
    let otel = b.init()?;
    let span = otel.new(RUN)?;
    span.log.attr(CONVERSATION_ID, "chat-a").info("inside");
    let timeout = Duration::from_secs(5);
    let r = rx.recv_timeout(timeout)?;
    let ctx = r.context.as_ref().unwrap();
    let log = LogRecord {
        trace_id: ctx.trace_id().to_bytes().to_vec(),
        span_id: ctx.span_id().to_bytes().to_vec(),
        attributes: ProtoAttrs::from(semconv::record_attributes(&r, SessionSource::LocalJourney)).0,
        ..Default::default()
    };
    let payload = ExportLogsServiceRequest {
        resource_logs: vec![ResourceLogs {
            resource: Some(Resource {
                attributes: ProtoAttrs::from(semconv::resource_attributes(&r.resource)).0,
                ..Default::default()
            }),
            scope_logs: vec![ScopeLogs {
                log_records: vec![log],
                ..Default::default()
            }],
            ..Default::default()
        }],
    };

    let server = Server::http("127.0.0.1:0").map_err(|e| anyhow!(e))?;
    let url = format!("http://{}/v1/logs", server.server_addr());
    let receiver = thread::spawn(move || -> Result<_> {
        let mut req = server
            .recv_timeout(timeout)?
            .ok_or_else(|| anyhow!("no OTLP request"))?;
        assert_eq!(req.url(), "/v1/logs");
        let mut data = Vec::new();
        req.as_reader().read_to_end(&mut data)?;
        req.respond(Response::empty(200))?;
        Ok(ExportLogsServiceRequest::decode(data.as_slice())?)
    });
    reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(timeout)
        .build()?
        .post(url)
        .header("content-type", "application/x-protobuf")
        .body(payload.encode_to_vec())
        .send()?
        .error_for_status()?;
    let received = receiver.join().unwrap()?;
    let group = &received.resource_logs[0];
    let resource = &group.resource.as_ref().unwrap().attributes;
    assert_eq!(resource.len(), 2);
    assert_eq!(text(resource, "service.name"), "demo");
    assert_eq!(
        text(resource, "service.instance.id"),
        otel.resource().service_instance_id.to_string()
    );
    let log = &group.scope_logs[0].log_records[0];
    assert_eq!(log.attributes.len(), 2);
    assert_eq!(
        text(&log.attributes, "session.id"),
        otel.resource().journey_id.to_string()
    );
    assert_eq!(text(&log.attributes, "gen_ai.conversation.id"), "chat-a");
    assert_eq!(log.trace_id, span.identity().trace_id().to_bytes());
    assert_eq!(log.span_id, span.identity().span_id().to_bytes());
    Ok(())
}

#[test]
fn loopback_decodes_filtered_otlp_requests_and_real_parentage() -> Result<()> {
    let server = Arc::new(Server::http("127.0.0.1:0").map_err(|e| anyhow!(e))?);
    let base = format!("http://{}", server.server_addr());
    let listener = server.clone();
    let receiver =
        thread::spawn(move || -> Result<_> {
            let mut records = Vec::new();
            for mut req in listener.incoming_requests() {
                assert!(req.headers().iter().any(|v| v.field.equiv("content-type")
                    && v.value.as_str() == "application/x-protobuf"));
                let mut data = vec![];
                req.as_reader().read_to_end(&mut data)?;
                records.push((req.url().to_owned(), data));
                req.respond(Response::from_data(Vec::new()))?;
            }
            Ok(records)
        });
    let tmp = tempfile::tempdir()?;
    let file = tmp.path().join("log.jsonl");
    let status = child("all")?
        .env("OTEL_SERVICE_NAME", "env-host")
        .env("CODEAGENT_OTEL_LOCAL_LOG", &file)
        .env(
            "CODEAGENT_OTEL_LOGS_ENDPOINT",
            format!("{base}/custom/logs"),
        )
        .env(
            "CODEAGENT_OTEL_METRICS_ENDPOINT",
            format!("{base}/primary/metrics"),
        )
        .env(
            "CODEAGENT_OTEL_TRACES_ENDPOINT",
            format!("{base}/custom/traces"),
        )
        .env(
            "CODEAGENT_OTEL_MODEL_METRICS_ENDPOINT",
            format!("{base}/other/metrics"),
        )
        .status()?;
    assert!(status.success());
    let status = child("logs")?
        .env("OTEL_SERVICE_NAME", "env-host")
        .env("CODEAGENT_OTEL_LOGS_ENDPOINT", format!("{base}/just/logs"))
        .status()?;
    assert!(status.success());
    server.unblock();
    let records = receiver.join().unwrap()?;
    let (mut logs, mut spans, mut primary, mut other, mut logs_only) =
        (vec![], vec![], vec![], vec![], 0);
    for (path, bytes) in records {
        let bytes = bytes.as_slice();
        match path.as_str() {
            "/custom/logs" => {
                let batch = ExportLogsServiceRequest::decode(bytes)?;
                let group = &batch.resource_logs[0];
                let resource = &group.resource.as_ref().unwrap().attributes;
                assert_eq!(text(resource, "service.name"), "env-host");
                assert_eq!(text(resource, "service.instance.id"), "node");
                logs.push(group.scope_logs[0].log_records[0].clone());
            }
            "/custom/traces" => spans.push(
                ExportTraceServiceRequest::decode(bytes)?.resource_spans[0].scope_spans[0].spans[0]
                    .clone(),
            ),
            "/primary/metrics" | "/other/metrics" => {
                let batch = ExportMetricsServiceRequest::decode(bytes)?;
                let metric = &batch.resource_metrics[0].scope_metrics[0].metrics[0];
                let cumulative = AggregationTemporality::Cumulative as i32;
                let attrs = match metric.data.as_ref().unwrap() {
                    metric::Data::Gauge(g) => &g.data_points[0].attributes,
                    metric::Data::Sum(s) => {
                        assert!(s.is_monotonic);
                        assert_eq!(s.aggregation_temporality, cumulative);
                        let point = &s.data_points[0];
                        assert!(point.start_time_unix_nano < point.time_unix_nano);
                        let expected = if primary.len() == 3 { 4 } else { 7 };
                        assert_eq!(point.value, Some(number_data_point::Value::AsInt(expected)));
                        &point.attributes
                    }
                    metric::Data::Histogram(h) => {
                        assert_eq!(h.aggregation_temporality, cumulative);
                        let d = &h.data_points[0];
                        assert_eq!(d.explicit_bounds, agent_otel::DURATION_BOUNDS_MS);
                        assert_eq!(d.bucket_counts.len(), d.explicit_bounds.len() + 1);
                        assert_eq!(d.count, d.bucket_counts.iter().sum::<u64>());
                        assert_eq!(d.bucket_counts[1], 1);
                        assert_eq!(d.sum, Some(if primary.len() == 5 { 5. } else { 11. }));
                        &d.attributes
                    }
                    _ => panic!("unsupported metric type"),
                };
                if metric.name == "queue.depth" {
                    assert!(attrs.is_empty())
                } else {
                    assert_eq!(attrs.len(), 2);
                    assert_eq!(text(attrs, "model.tier"), "fast")
                }
                let output = if path.starts_with("/primary") {
                    &mut primary
                } else {
                    &mut other
                };
                output.push(metric.name.clone());
            }
            "/just/logs" => logs_only += 1,
            _ => panic!("unsubscribed signal"),
        }
    }
    assert_eq!(logs_only, 2);
    assert_eq!(
        primary,
        [
            "model.latency",
            "model.tokens",
            "queue.depth",
            "model.requests",
            "model.requests",
            "model.duration",
            "model.duration"
        ]
    );
    assert_eq!(other, primary[..2]);
    assert_eq!(logs.len(), 2);
    assert_eq!(spans.len(), 3);
    let server = &spans[0];
    assert_eq!(server.kind, SpanKind::Server as i32);
    assert_eq!(server.trace_id, [0x11; 16]);
    assert_eq!(server.parent_span_id, [0x22; 8]);
    assert_eq!(server.trace_state, "vendor=state");
    assert_eq!(
        text(&server.attributes, "client.journey_id"),
        "client-journey"
    );
    let journey = text(&server.attributes, "journey_id");
    assert_ne!(journey, "client-journey");
    assert_eq!(text(&logs[0].attributes, "journey_id"), journey);
    assert_eq!(logs[0].span_id, server.span_id);
    assert_eq!(logs[0].trace_id, server.trace_id);
    assert!(logs[1].trace_id.is_empty() && logs[1].span_id.is_empty());
    assert_eq!(text(&spans[1].attributes, "session_id"), "demo");
    assert_eq!(spans[2].links[0].span_id, server.span_id);
    assert_eq!(spans[2].links[0].trace_id, server.trace_id);
    assert_eq!(spans[2].status.as_ref().unwrap().code, 2);
    assert_eq!(spans[1].kind, SpanKind::Client as i32);
    assert_eq!(spans[1].parent_span_id, spans[2].span_id);
    assert!(spans[2].parent_span_id.is_empty());
    assert_eq!(text(&spans[2].attributes, "turn.result"), "ok");
    #[cfg(feature = "local")]
    {
        let line: serde_json::Value = serde_json::from_slice(&std::fs::read(file)?)?;
        assert_eq!(line["message"], "done");
        assert_eq!(line["attributes"]["journey_id"], journey);
        assert_eq!(line["attributes"]["items"], 2);
    }
    Ok(())
}

#[test]
fn reject_unsafe_endpoints_and_headers_without_disclosing_credentials() -> Result<()> {
    for (url, setting, value) in [
        (
            "http://example.invalid/v1/logs",
            "AUTH_TOKEN",
            "do-not-print",
        ),
        ("http://127.0.0.1/v1/logs", "AUTH_TOKEN", "do-not-print"),
        (
            "https://example.invalid/v1/logs?key=do-not-print",
            "HEADERS",
            "{}",
        ),
        (
            "https://example.invalid/v1/logs",
            "HEADERS",
            r#"{"Host":"do-not-print"}"#,
        ),
        ("https://example.invalid/v1/logs", "HEADERS", "do-not-print"),
    ] {
        let output = child("bad")?
            .env("CODEAGENT_OTEL_LOGS_ENDPOINT", url)
            .env(format!("CODEAGENT_OTEL_{setting}"), value)
            .output()?;
        assert!(output.status.success());
    }
    Ok(())
}
