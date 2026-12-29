//! Independent server-side application, invoked with a synthetic W3C carrier.
use agent_otel::{InitOptions, headers, init, metrics, spans};
use std::collections::HashMap;
fn main() -> anyhow::Result<()> {
    let args: Vec<_> = std::env::args().collect();
    let carrier = HashMap::from([
        (headers::TRACEPARENT.to_owned(), args[1].clone()),
        (headers::JOURNEY_ID.to_owned(), args[2].clone()),
    ]);
    let host = init(
        InitOptions::builder()
            .service_name("server")
            .local_log("server.jsonl")
            .build(),
    )?;
    host.log.debug("server ready");
    let server = host.trace.accept(spans::HANDLE_REQUEST, &carrier);
    let model = server.start_span(spans::MODEL_CALL);
    model.in_scope(|| host.log.info("response"));
    host.metric.gauge(metrics::MODEL_TOKENS, 42);
    host.metric.histogram(metrics::MODEL_DURATION, 12.5);
    model.end();
    server.end();
    host.shutdown()?;
    Ok(())
}
