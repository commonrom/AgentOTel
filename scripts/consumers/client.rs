//! A client binary with a separate test-runner mode. Decode OTLP independently.
use agent_otel::{InitOptions, headers, init, metrics, spans, traces};
use anyhow::{Result, anyhow, ensure};
use opentelemetry_proto::tonic::{
    collector::{
        logs::v1::ExportLogsServiceRequest, metrics::v1::ExportMetricsServiceRequest,
        trace::v1::ExportTraceServiceRequest,
    },
    common::v1::{KeyValue, any_value::Value},
    logs::v1::LogRecord,
    metrics::v1::{Metric, metric, number_data_point},
    trace::v1::{Span, span::SpanKind},
};
use prost::Message;
use std::{
    collections::{BTreeSet, HashMap},
    process::Command,
    sync::Arc,
    thread,
};
use tiny_http::{Response, Server};

fn client(server: &str) -> Result<()> {
    let host = init(
        InitOptions::builder()
            .service_name("client")
            .local_log("client.jsonl")
            .build(),
    )?;
    host.log.info("startup");
    let turn = host.trace.start_in_session(traces::AGENT_TURN, "sample");
    let request = turn.start_client(spans::SDK_REQUEST);
    let mut carrier = HashMap::new();
    request.inject(&mut carrier);
    request.in_scope(|| host.log.info("request"));
    host.metric.gauge(metrics::QUEUE_DEPTH, 3);
    host.metric.gauge(metrics::MODEL_LATENCY, 12);
    host.metric.counter(metrics::MODEL_REQUESTS, 1);
    ensure!(
        Command::new(server)
            .arg(&carrier[headers::TRACEPARENT])
            .arg(&carrier[headers::JOURNEY_ID])
            .status()?
            .success(),
        "server exit"
    );
    request.end();
    turn.end();
    host.shutdown()?;
    Ok(())
}

fn field<'a>(tags: &'a [KeyValue], key: &str) -> &'a str {
    let v = tags
        .iter()
        .find(|kv| kv.key == key)
        .unwrap()
        .value
        .as_ref()
        .unwrap()
        .value
        .as_ref()
        .unwrap();
    let Value::StringValue(text) = v else {
        panic!("expected text")
    };
    text
}
#[derive(Default)]
struct Captured {
    logs: Vec<LogRecord>,
    spans: Vec<Span>,
    metrics: Vec<Metric>,
    services: BTreeSet<String>,
}
fn collect(server: Arc<Server>) -> thread::JoinHandle<Result<Captured>> {
    thread::spawn(move || {
        let mut out = Captured::default();
        for mut req in server.incoming_requests() {
            let mut data = vec![];
            req.as_reader().read_to_end(&mut data)?;
            let data = data.as_slice();
            macro_rules! read {
                ($ty:ty,$resources:ident,$scopes:ident,$items:ident,$dest:ident) => {
                    for group in <$ty>::decode(data)?.$resources {
                        out.services.insert(
                            field(&group.resource.unwrap().attributes, "service.name").to_owned(),
                        );
                        for scope in group.$scopes {
                            out.$dest.extend(scope.$items);
                        }
                    }
                };
            }
            match req.url() {
                "/v1/logs" => read!(
                    ExportLogsServiceRequest,
                    resource_logs,
                    scope_logs,
                    log_records,
                    logs
                ),
                "/v1/traces" => read!(
                    ExportTraceServiceRequest,
                    resource_spans,
                    scope_spans,
                    spans,
                    spans
                ),
                "/v1/metrics" => read!(
                    ExportMetricsServiceRequest,
                    resource_metrics,
                    scope_metrics,
                    metrics,
                    metrics
                ),
                _ => anyhow::bail!("unexpected path"),
            }
            req.respond(Response::empty(200))?;
        }
        Ok(out)
    })
}
fn main() -> Result<()> {
    let server = std::env::args().nth(1).unwrap();
    if std::env::var_os("SMOKE_CLIENT").is_some() {
        return client(&server);
    }
    let bind = || {
        Server::http("127.0.0.1:0")
            .map(Arc::new)
            .map_err(|e| anyhow!(e))
    };
    let a = bind()?;
    let c = bind()?;
    let all = collect(a.clone());
    let model = collect(c.clone());
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.env_clear()
        .env("SMOKE_CLIENT", "1")
        .arg(server)
        .env("CODEAGENT_OTEL_ENABLED", "true");
    for signal in ["logs", "metrics", "traces"] {
        cmd.env(
            format!("CODEAGENT_OTEL_{}_ENDPOINT", signal.to_uppercase()),
            format!("http://{}/v1/{signal}", a.server_addr()),
        );
    }
    cmd.env(
        "CODEAGENT_OTEL_MODEL_METRICS_ENDPOINT",
        format!("http://{}/v1/metrics", c.server_addr()),
    );
    let status = cmd.status()?;
    a.unblock();
    c.unblock();
    let all = all.join().unwrap()?;
    let model = model.join().unwrap()?;
    ensure!(status.success(), "client exit");
    assert_eq!(
        all.services,
        BTreeSet::from(["client".into(), "server".into()])
    );
    assert_eq!(model.services, all.services);
    assert_eq!(
        (all.logs.len(), all.metrics.len(), all.spans.len()),
        (4, 5, 4)
    );
    assert_eq!(
        (model.logs.len(), model.metrics.len(), model.spans.len()),
        (0, 2, 0)
    );
    for (name, value) in [("model.latency", 12), ("model.tokens", 42)] {
        let m = model.metrics.iter().find(|m| m.name == name).unwrap();
        assert!(all.metrics.contains(m));
        let Some(metric::Data::Gauge(g)) = &m.data else {
            panic!("wrong metric type")
        };
        assert_eq!(
            g.data_points[0].value,
            Some(number_data_point::Value::AsInt(value))
        );
    }
    assert!(
        all.metrics
            .iter()
            .any(|m| matches!(&m.data,Some(metric::Data::Sum(s)) if s.is_monotonic))
    );
    assert!(all.metrics.iter().any(
        |m| matches!(&m.data,Some(metric::Data::Histogram(h)) if h.data_points[0].sum==Some(12.5))
    ));
    let find = |name: &str| all.spans.iter().find(|s| s.name == name).unwrap();
    let chain = [
        find("agent.turn"),
        find("sdk.request"),
        find("request.handle"),
        find("model.call"),
    ];
    assert!(chain[0].parent_span_id.is_empty());
    assert_eq!(chain[1].kind, SpanKind::Client as i32);
    assert_eq!(chain[2].kind, SpanKind::Server as i32);
    for pair in chain.windows(2) {
        assert_eq!(pair[0].trace_id, pair[1].trace_id);
        assert_eq!(pair[0].span_id, pair[1].parent_span_id);
    }
    let journey = field(&chain[0].attributes, "journey_id");
    assert_ne!(journey, field(&chain[2].attributes, "journey_id"));
    assert_eq!(journey, field(&chain[2].attributes, "client.journey_id"));
    for index in [1, 3] {
        assert!(
            all.logs
                .iter()
                .any(|l| l.span_id == chain[index].span_id && l.trace_id == chain[index].trace_id)
        );
    }
    for (service, expected) in [("client", 2), ("server", 1)] {
        let raw = std::fs::read_to_string(format!("{service}.jsonl"))?;
        assert_eq!(raw.lines().count(), expected);
        for line in raw.lines() {
            let row: serde_json::Value = serde_json::from_str(line)?;
            assert_eq!(row["service"], service);
            assert_eq!(row["level"], "INFO");
        }
    }
    println!(
        "PASS: two Git consumers; A=4 logs + 5 metrics + 4 spans; B=3 local INFO; C=2 model gauges; distinct journeys, one four-span trace"
    );
    Ok(())
}
