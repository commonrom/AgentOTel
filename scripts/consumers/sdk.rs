//! No subscriber, initialization or shutdown of its own.
pub fn send(journey: &str) {
    let runtime = agent_otel::global().expect("host runtime");
    assert_eq!(runtime.journey_id(), journey);
    runtime.log.info("from-sdk");
}
