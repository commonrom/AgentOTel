//! The process boundary is real. Only application HTTP/SSE goes through this socket;
//! local logs provide a second independent observation of the span IDs.
#![cfg(all(feature = "otlp", feature = "local"))]
use agent_otel::{
    AgentOTel, Attributes, InitOptions, RequestContextStore, headers, init, spans, traces,
};
use anyhow::{Result, anyhow};
use http::{HeaderMap, HeaderName, HeaderValue};
use reqwest::blocking::Client;
use serde_json::{Value, json};
use std::{path::Path, process::Command, thread, time::Duration};
use tiny_http::{Header, Response, Server};

fn interact(host: &AgentOTel, address: &str, session: &str) -> Result<()> {
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()?;
    let turn = host.trace.start_in_session(traces::AGENT_TURN, session);
    let mut store = RequestContextStore::new(turn.context());
    let mut parent = turn.span_id();
    for hop in 0..2 {
        let request = store.begin_http(&host.trace, spans::SDK_REQUEST).unwrap();
        assert_eq!(request.parent_span_id().as_deref(), Some(parent.as_str()));
        let mut map = HeaderMap::new();
        request.inject_http(&mut map)?;
        store.negotiate_sse(&mut map);
        assert_eq!(map[headers::JOURNEY_ID], host.journey_id());
        request.in_scope(|| {
            host.log
                .info_with("sending", Attributes::new().with("hop", hop))
        });
        let response = client
            .get(format!("http://{address}/events"))
            .headers(map)
            .send()?
            .error_for_status()?;
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        assert!(store.update_from_headers(response.headers()));
        let server = store.snapshot().unwrap();
        assert_eq!(server.trace_id(), turn.trace_id());
        assert_ne!(response.headers()[headers::JOURNEY_ID], host.journey_id());
        let body = response.text()?;
        let event: Value = serde_json::from_str(body.trim().strip_prefix("data: ").unwrap())?;
        assert_eq!(event["parent"], request.span_id());
        assert_eq!(event["server"], server.span_id());
        assert!(store.update_from_payload(&event));
        let cursor = store.snapshot().unwrap();
        assert_eq!(cursor.session_id(), Some(session));
        assert_ne!(cursor.span_id(), server.span_id());
        parent = cursor.span_id();
    }
    Ok(())
}

#[test]
fn client_process() -> Result<()> {
    let Ok(addr) = std::env::var("TEST_STREAM_ADDRESS") else {
        return Ok(());
    };
    let otel = init(
        InitOptions::builder()
            .service_name("client")
            .without_env()
            .local_log("client.jsonl")
            .build(),
    )?;
    otel.log.info("startup");
    thread::scope(|s| -> Result<()> {
        let a = s.spawn(|| interact(&otel, &addr, "alpha"));
        let b = s.spawn(|| interact(&otel, &addr, "beta"));
        a.join().unwrap()?;
        b.join().unwrap()?;
        Ok(())
    })?;
    otel.shutdown()?;
    Ok(())
}

fn rows(path: &Path) -> Result<Vec<Value>> {
    Ok(std::fs::read_to_string(path)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?)
}

#[test]
fn independent_journeys_concurrent_streams_and_reconnect() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let server = Server::http("127.0.0.1:0").map_err(|e| anyhow!(e))?;
    let file = dir.path().join("server.jsonl");
    let host = init(
        InitOptions::builder()
            .service_name("server")
            .without_env()
            .local_log(&file)
            .build(),
    )?;
    let mut client = Command::new(std::env::current_exe()?)
        .args(["--exact", "client_process", "--nocapture"])
        .current_dir(dir.path())
        .env("TEST_STREAM_ADDRESS", server.server_addr().to_string())
        .spawn()?;
    for _ in 0..4 {
        let Some(req) = server.recv_timeout(Duration::from_secs(10))? else {
            break;
        };
        let mut map = HeaderMap::new();
        for h in req.headers() {
            map.append(
                HeaderName::from_bytes(h.field.as_str().as_str().as_bytes())?,
                HeaderValue::from_bytes(h.value.as_bytes())?,
            );
        }
        assert_eq!(map[headers::SSE_TRACE_CONTEXT], "1");
        let incoming = host.trace.accept_http(spans::HANDLE_REQUEST, &map);
        assert!(incoming.context().session_id().is_none());
        let parent = incoming.parent_span_id().unwrap();
        incoming.in_scope(|| {
            host.log
                .info_with("handling", Attributes::new().with("parent", parent.clone()))
        });
        let publish = incoming.start_span(spans::TOOL_CALL);
        let event = json!({"parent":parent,"server":incoming.span_id(),"metadata":publish.context().sse_metadata()});
        let mut response_headers = HeaderMap::new();
        incoming.inject_http(&mut response_headers)?;
        let mut response = Response::from_string(format!("data: {event}\n\n"))
            .with_header(Header::from_bytes("Content-Type", "text/event-stream").unwrap());
        for (name, value) in &response_headers {
            response.add_header(Header::from_bytes(name.as_str(), value.as_bytes()).unwrap());
        }
        req.respond(response)?;
    }
    assert!(client.wait()?.success());
    host.shutdown()?;
    let sent = rows(&dir.path().join("client.jsonl"))?;
    let received = rows(&file)?;
    assert_eq!((sent.len(), received.len()), (5, 4));
    assert!(sent[0].get("trace_id").is_none());
    assert_ne!(
        sent[0]["attributes"]["journey_id"],
        received[0]["attributes"]["journey_id"]
    );
    let mut trace_ids = Vec::new();
    for session in ["alpha", "beta"] {
        let pair: Vec<_> = sent
            .iter()
            .filter(|l| l["attributes"]["session_id"] == session)
            .collect();
        assert_eq!(pair.len(), 2);
        assert_eq!(pair[0]["trace_id"], pair[1]["trace_id"]);
        trace_ids.push(&pair[0]["trace_id"]);
        for request in pair {
            let matching: Vec<_> = received
                .iter()
                .filter(|l| l["attributes"]["parent"] == request["span_id"])
                .collect();
            assert_eq!(matching.len(), 1);
            assert_eq!(matching[0]["trace_id"], request["trace_id"]);
            assert_ne!(matching[0]["span_id"], request["span_id"]);
        }
    }
    assert_ne!(trace_ids[0], trace_ids[1]);
    Ok(())
}
