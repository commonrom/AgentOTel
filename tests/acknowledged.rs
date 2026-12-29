#![cfg(feature = "otlp")]
use agent_otel::acknowledged::{Destination, Failure, Signal};
use std::time::Duration;
use tiny_http::{Header, Response, Server};

#[tokio::test]
async fn delivery_returns_partial_retry_and_reject_without_replaying() -> anyhow::Result<()> {
    let server = Server::http("127.0.0.1:0").unwrap();
    let url = reqwest::Url::parse(&format!("http://{}/", server.server_addr()))?;
    let make = |traces, headers: &[(String, String)]| {
        Destination::new(
            url.join("logs")?,
            url.join("metrics")?,
            traces,
            headers,
            None,
            Duration::from_secs(3),
        )
    };
    assert!(
        make(
            url.join("trace")?,
            &[("authorization".into(), "sample".into())]
        )
        .is_err()
    );
    assert!(make(reqwest::Url::parse("https://example.invalid/trace")?, &[]).is_err());
    let dest = make(url.join("trace")?, &[])?;
    let worker = std::thread::spawn(move || {
        for (path, status, body) in [
            (
                "/logs",
                200,
                br#"{"partialSuccess":{"rejectedLogRecords":"2"}}"#.to_vec(),
            ),
            ("/metrics", 429, vec![]),
            ("/trace", 200, vec![0; 65537]),
            ("/trace", 200, vec![]),
        ] {
            let request = server
                .recv_timeout(Duration::from_secs(4))
                .unwrap()
                .unwrap();
            assert_eq!(request.url(), path);
            let response = Response::from_data(body)
                .with_status_code(status)
                .with_header(Header::from_bytes("Retry-After", "5").unwrap());
            request.respond(response).unwrap();
        }
    });
    assert_eq!(dest.submit(Signal::Logs, vec![]).await, Ok(2));
    assert_eq!(
        dest.submit(Signal::Metrics, vec![]).await,
        Err(Failure::Retry(Some(Duration::from_secs(5))))
    );
    assert!(matches!(
        dest.submit(Signal::Traces, vec![]).await,
        Err(Failure::Rejected(_))
    ));
    assert_eq!(dest.submit(Signal::Traces, vec![]).await, Ok(0));
    worker.join().unwrap();
    assert_eq!(
        Signal::Logs.rejected(br#"{"partialSuccess":{"rejectedDataPoints":1}}"#, true),
        None
    );
    assert_eq!(Signal::Metrics.rejected(&[10, 2, 8, 2], false), Some(2));
    Ok(())
}
