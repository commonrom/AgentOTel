#![cfg(feature = "runtime")]
use agent_otel::{InitOptions, MetricValue, ModelDims, ModelTier, QueueKind, init, metrics};
use std::time::Duration;

#[test]
fn cumulative_by_series_consistent_under_concurrency_and_reset_by_journey() -> anyhow::Result<()> {
    let new = || {
        init(
            InitOptions::builder()
                .service_name("metrics")
                .without_env()
                .build(),
        )
    };
    let otel = new()?;
    let m = &otel.metric;
    let fast = ModelDims {
        tier: ModelTier::Fast,
        streaming: true,
    };
    let standard = ModelDims {
        tier: ModelTier::Standard,
        ..fast
    };
    m.gauge(metrics::QUEUE_DEPTH, 10);
    m.gauge(metrics::QUEUE_DEPTH, 2);
    m.counter_with(metrics::MODEL_REQUESTS, 5, standard);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(move || {
                for _ in 0..100 {
                    m.counter_with(metrics::MODEL_REQUESTS, 1, fast);
                }
            });
        }
    });
    m.counter(metrics::QUEUE_DROPPED, u64::MAX);
    m.counter(metrics::QUEUE_DROPPED, 1);
    for ms in [-1., f64::NAN, f64::INFINITY, 0., 1., 1.5, 5001.] {
        m.histogram(metrics::MODEL_DURATION, ms);
    }
    m.record_duration(metrics::MODEL_DURATION, Duration::from_millis(5));
    let values = m.snapshot();
    assert_eq!(values.len(), 5);
    assert_eq!(values[0].value, MetricValue::Gauge(2));
    assert_eq!(values[1].value, MetricValue::Counter(5));
    assert_eq!(values[2].value, MetricValue::Counter(800));
    assert_eq!(values[3].value, MetricValue::Counter(i64::MAX));
    let MetricValue::Histogram(d) = &values[4].value else {
        panic!("expected distribution")
    };
    assert_eq!((d.min, d.max, d.count, d.sum), (0., 5001., 5, 5008.5));
    assert_eq!(&d.bucket_counts[..2], &[2, 2]);
    assert_eq!(d.bucket_counts.last(), Some(&1));
    let early_error = || -> Result<(), ()> {
        let _timer = m.start_timer_with(metrics::QUEUE_WAIT, QueueKind::Input);
        Err(())
    };
    assert!(early_error().is_err());
    m.start_timer_with(metrics::QUEUE_WAIT, QueueKind::Input)
        .end();
    let snapshot = m.snapshot();
    let MetricValue::Histogram(d) = &snapshot[5].value else {
        panic!("timer missing")
    };
    assert_eq!(d.count, 2);
    assert_eq!(snapshot[4].time_ns, values[4].time_ns);
    assert_eq!(snapshot[5].dimensions.iter().count(), 1);
    otel.shutdown()?;
    assert!(new()?.metric.snapshot().is_empty());
    Ok(())
}
