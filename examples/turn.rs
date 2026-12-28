use agent_otel::{Attributes, InitOptions, ModelDims, ModelTier, init, metrics, spans, traces};

fn main() -> anyhow::Result<()> {
    let otel = init(
        InitOptions::builder()
            .service_name("example")
            .without_env()
            .local_log("turn.jsonl")
            .build(),
    )?;
    otel.log.info("ready");
    let mut turn = otel.trace.start(traces::AGENT_TURN);
    turn.set_attribute("session.id", "example-session");
    let mut call = turn.start_span(spans::MODEL_CALL);
    call.set_attribute("model.name", "example");
    call.in_scope(|| {
        otel.log
            .info_with("completed", Attributes::new().with("attempt", 1));
        otel.metric.gauge_with(
            metrics::MODEL_LATENCY,
            240,
            ModelDims {
                tier: ModelTier::Fast,
                streaming: true,
            },
        );
    });
    call.end();
    turn.end();
    otel.shutdown()?;
    Ok(())
}
