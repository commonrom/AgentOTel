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
    let turn = otel
        .trace
        .start_in_session(traces::AGENT_TURN, "example-session");
    let mut call = turn.start_span(spans::MODEL_CALL);
    call.set_attribute("model.name", "example");
    call.in_scope(|| {
        otel.log
            .info_with("completed", Attributes::new().with("attempt", 1));
        let dims = ModelDims {
            tier: ModelTier::Fast,
            streaming: true,
        };
        let _timer = otel.metric.start_timer_with(metrics::MODEL_DURATION, dims);
        otel.metric.counter_with(metrics::MODEL_REQUESTS, 1, dims);
        otel.metric.gauge_with(metrics::MODEL_LATENCY, 240, dims);
    });
    call.end();
    turn.end();
    assert_eq!(otel.metric.snapshot().len(), 3);
    otel.shutdown()?;
    Ok(())
}
