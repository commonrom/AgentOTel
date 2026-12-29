//! Faults are injected only into a child with an isolated, loopback-only environment.
#![cfg(feature = "otlp")]
use agent_otel::{AdapterStats, AgentOTel, Attributes, InitOptions, init, metrics, spans, traces};
use anyhow::{Result, anyhow, ensure};
use opentelemetry_proto::tonic::collector::{
    logs::v1::{ExportLogsPartialSuccess, ExportLogsServiceRequest, ExportLogsServiceResponse},
    metrics::v1::ExportMetricsServiceRequest,
    trace::v1::ExportTraceServiceRequest,
};
use prost::Message;
use std::{
    net::TcpListener,
    process::Command,
    thread,
    time::{Duration, Instant},
};
use tiny_http::{Header, Request, Response, Server};

fn await_stats(host: &AgentOTel, ok: impl Fn(&AdapterStats) -> bool) -> Result<AdapterStats> {
    let start = Instant::now();
    loop {
        let s = host.diagnostics().remove(0);
        if ok(&s) {
            return Ok(s);
        }
        ensure!(start.elapsed() < Duration::from_secs(8), "stalled: {s:?}");
        thread::sleep(Duration::from_millis(2));
    }
}
fn read(server: &Server) -> Result<(Request, Vec<u8>)> {
    let mut req = server
        .recv_timeout(Duration::from_secs(6))?
        .ok_or_else(|| anyhow!("missing request"))?;
    let mut data = Vec::new();
    req.as_reader().read_to_end(&mut data)?;
    ensure!(
        !data
            .windows(b"never-export".len())
            .any(|w| w == b"never-export"),
        "unredacted data on wire"
    );
    Ok((req, data))
}
fn listen(addr: &str) -> Result<Server> {
    Server::http(addr).map_err(|e| anyhow!(e))
}

#[test]
fn fixture() -> Result<()> {
    let Ok(case) = std::env::var("DELIVERY_CASE") else {
        return Ok(());
    };
    let result = init(InitOptions::builder().service_name("test").build());
    if case == "invalid" {
        assert!(result.is_err());
        return Ok(());
    }
    let host = result?;
    let addr = std::env::var("DELIVERY_ADDRESS")?;
    if case == "offline" {
        host.log.info("before listener");
        let early = await_stats(&host, |s| s.retries >= 2)?;
        assert_eq!(early.delivered, 0);
        let server = listen(&addr)?;
        let (req, data) = read(&server)?;
        assert_eq!(
            ExportLogsServiceRequest::decode(data.as_slice())?.resource_logs[0].scope_logs[0]
                .log_records
                .len(),
            1
        );
        req.respond(Response::empty(200))?;
        let s = await_stats(&host, |s| s.delivered == 1)?;
        println!("restored: {s:?}");
        assert!(s.attempts >= 3);
        host.shutdown()?;
        return Ok(());
    }
    let server = listen(&addr)?;
    if case == "pressure" {
        return pressure(host, server);
    }
    for i in 0..4 {
        host.log.info_with(
            "Authorization: Bearer never-export",
            Attributes::new()
                .with("number", i)
                .with("password", "never-export"),
        );
    }
    if case == "mixed" {
        let root = host.trace.start(traces::AGENT_TURN);
        let mut call = root.start_span(spans::MODEL_CALL);
        call.set_attribute("note", "api_key=never-export");
        call.end();
        root.end();
        for n in 0..3 {
            host.metric.gauge(metrics::QUEUE_DEPTH, n);
        }
    }
    let (request, body) = read(&server)?;
    let started = Instant::now();
    assert_eq!(request.url(), "/logs");
    let logs = ExportLogsServiceRequest::decode(body.as_slice())?;
    let group = &logs.resource_logs[0];
    assert_eq!(group.scope_logs[0].log_records.len(), 4);
    let tags = &group.resource.as_ref().unwrap().attributes;
    assert!(
        tags.iter().any(|tag| tag.key == "service.version"
            && format!("{:?}", tag.value).contains("custom-version"))
    );
    assert!(
        tags.iter()
            .any(|tag| tag.key == "api.key" && format!("{:?}", tag.value).contains("REDACTED"))
    );
    match case.as_str() {
        "mixed" => {
            request.respond(Response::empty(200))?;
            let (req, data) = read(&server)?;
            assert_eq!(req.url(), "/traces");
            assert_eq!(
                ExportTraceServiceRequest::decode(data.as_slice())?.resource_spans[0].scope_spans
                    [0]
                .spans
                .len(),
                2
            );
            req.respond(Response::empty(200))?;
            let (req, data) = read(&server)?;
            assert_eq!(req.url(), "/metrics");
            assert_eq!(
                ExportMetricsServiceRequest::decode(data.as_slice())?.resource_metrics[0]
                    .scope_metrics[0]
                    .metrics
                    .len(),
                3
            );
            req.respond(Response::empty(200))?;
            let stats = await_stats(&host, |s| s.delivered == 9)?;
            assert_eq!((stats.batches, stats.attempts, stats.retries), (3, 3, 0));
            assert_eq!(host.shutdown()?, Some(vec![("otlp", 9)]));
        }
        "retry" => {
            request.respond(
                Response::empty(429).with_header(Header::from_bytes("Retry-After", "1").unwrap()),
            )?;
            let (again, repeat) = read(&server)?;
            assert_eq!(repeat, body);
            assert!(started.elapsed() >= Duration::from_millis(950));
            let limited = Instant::now();
            again.respond(Response::empty(503))?;
            let (last, repeat) = read(&server)?;
            assert!(limited.elapsed() >= Duration::from_millis(75));
            assert_eq!(repeat, body);
            last.respond(Response::empty(200))?;
            let stats = await_stats(&host, |s| s.delivered == 4)?;
            assert_eq!((stats.attempts, stats.retries, stats.failed), (3, 2, 0));
            host.shutdown()?;
        }
        "partial" | "permanent" | "malformed" => {
            let count = if case == "partial" {
                let ack = ExportLogsServiceResponse {
                    partial_success: Some(ExportLogsPartialSuccess {
                        rejected_log_records: 1,
                        error_message: "never-export".into(),
                    }),
                };
                request.respond(Response::from_data(ack.encode_to_vec()))?;
                1
            } else if case == "permanent" {
                request.respond(Response::empty(400))?;
                4
            } else {
                request.respond(Response::from_data(vec![255u8]))?;
                4
            };
            let stats = await_stats(&host, |s| s.failed > 0)?;
            assert_eq!(
                (stats.delivered, stats.failed, stats.retries),
                (4 - count, count, 0)
            );
            let err = host.shutdown().unwrap_err().to_string();
            assert!(!err.contains("never-export"));
            assert!(!err.contains(&addr));
        }
        _ => panic!("unknown case"),
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn memory_kib() -> usize {
    let text = std::fs::read_to_string("/proc/self/status").unwrap();
    text.lines()
        .find(|line| line.starts_with("VmRSS:"))
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap()
}

fn pressure(host: agent_otel::ObservationGuard, server: Server) -> Result<()> {
    host.log.info("hold first request");
    let (_blocked, _) = read(&server)?;
    #[cfg(target_os = "linux")]
    let initial = memory_kib();
    let start = Instant::now();
    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for _ in 0..6250 {
                    host.log.info("bounded");
                }
            });
        }
    });
    let stats = host.diagnostics().remove(0);
    println!("50000 submissions in {:?}, {stats:?}", start.elapsed());
    assert_eq!(
        stats.delivered + stats.pending + stats.dropped + stats.failed,
        50001
    );
    assert!(stats.dropped > 49000);
    assert!(stats.pending <= 32 + 16);
    #[cfg(target_os = "linux")]
    {
        let after = memory_kib();
        println!("RSS KiB: {initial} -> {after}");
        assert!(after.saturating_sub(initial) < 64 * 1024);
    }
    let closing = Instant::now();
    let err = host.shutdown().unwrap_err().to_string();
    println!("saturated shutdown took {:?}: {err}", closing.elapsed());
    assert!(err.contains("not queued") && err.contains("deadline"));
    assert!(closing.elapsed() < Duration::from_secs(1));
    Ok(())
}

#[test]
fn real_http_failures_backpressure_and_recovery() -> Result<()> {
    for case in [
        "invalid",
        "mixed",
        "retry",
        "partial",
        "permanent",
        "malformed",
        "offline",
        "pressure",
    ] {
        let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let mut cmd = Command::new(std::env::current_exe()?);
        cmd.env_clear()
            .args(["--exact", "fixture", "--nocapture"])
            .env("DELIVERY_CASE", case)
            .env("DELIVERY_ADDRESS", port.to_string())
            .env("CODEAGENT_OTEL_ENABLED", "true")
            .env(
                "OTEL_RESOURCE_ATTRIBUTES",
                "api.key=never-export,service.version=old,region=test",
            )
            .env("OTEL_SERVICE_VERSION", "custom-version")
            .env("CODEAGENT_OTEL_BATCH_WAIT_MS", "100")
            .env("CODEAGENT_OTEL_BATCH_SIZE", "16")
            .env("CODEAGENT_OTEL_QUEUE_CAPACITY", "32");
        for signal in ["logs", "metrics", "traces"] {
            cmd.env(
                format!("CODEAGENT_OTEL_{}_ENDPOINT", signal.to_uppercase()),
                format!("http://{port}/{signal}"),
            );
        }
        match case {
            "invalid" => {
                cmd.env("CODEAGENT_OTEL_BATCH_SIZE", "0");
            }
            "offline" => {
                cmd.env("CODEAGENT_OTEL_MAX_RETRIES", "6")
                    .env("CODEAGENT_OTEL_RETRY_BASE_MS", "80");
            }
            "pressure" => {
                cmd.env("CODEAGENT_OTEL_REQUEST_TIMEOUT_MS", "30000")
                    .env("CODEAGENT_OTEL_SHUTDOWN_TIMEOUT_MS", "100");
            }
            "retry" => {
                cmd.env("CODEAGENT_OTEL_REQUESTS_PER_SECOND", "10")
                    .env("CODEAGENT_OTEL_RETRY_BASE_MS", "1");
            }
            _ => {}
        }
        ensure!(cmd.status()?.success(), "failed: {case}");
        println!("{case} passed");
    }
    Ok(())
}
