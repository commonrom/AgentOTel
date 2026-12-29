#![cfg(feature = "native")]
use agent_otel::{InitOptions, global, init, native};
use opentelemetry::trace::{Span, Tracer};
use opentelemetry_sdk::metrics::data::{AggregatedMetrics, MetricData};

#[test]
fn pulls_share_callbacks_and_do_not_reset_histograms() -> anyhow::Result<()> {
    let guard = init(
        InitOptions::builder()
            .service_name("demo")
            .without_env()
            .build(),
    )?;
    let other = global().unwrap();
    assert!(std::ptr::eq(guard.native_metrics(), other.native_metrics()));
    let meters = guard.native_metrics().meter("sample");
    let _callback = meters
        .f64_observable_gauge("depth")
        .with_callback(|g| g.observe(-0.25, &[]))
        .build();
    meters
        .f64_histogram("latency")
        .with_boundaries(vec![1.0, 2.0])
        .build()
        .record(1.75, &[]);
    for _ in 0..2 {
        let snapshot = other.native_metrics().collect()?;
        let mut count = 0;
        for metric in snapshot.scope_metrics().flat_map(|scope| scope.metrics()) {
            match metric.data() {
                AggregatedMetrics::F64(MetricData::Gauge(g)) => {
                    assert_eq!(g.data_points().next().unwrap().value(), -0.25)
                }
                AggregatedMetrics::F64(MetricData::Histogram(h)) => {
                    let point = h.data_points().next().unwrap();
                    assert_eq!(point.sum(), 1.75);
                    assert_eq!(point.bounds().collect::<Vec<_>>(), [1.0, 2.0]);
                }
                _ => panic!("unexpected instrument"),
            }
            count += 1;
        }
        assert_eq!(count, 2);
    }
    assert!(
        native::tracer("scope")
            .start("work")
            .span_context()
            .is_valid()
    );
    use opentelemetry::{
        Context,
        trace::{SpanKind, TraceContextExt},
    };
    let tracer = native::tracer("scope");
    let root = Context::new().with_span(tracer.start("entry"));
    let parent = root.span().span_context().clone();
    let task = tracer.start_with_context("task", &root);
    let item = native::Declaration::Span(agent_otel::spans::SUBMIT);
    let mirror = |p| {
        global()
            .unwrap()
            .adopt_native(item, SpanKind::Internal, task.span_context(), Some(p))
    };
    assert!(mirror(task.span_context()).is_none());
    let unrelated = tracer.start("unrelated");
    assert!(mirror(unrelated.span_context()).is_none());
    let projection = mirror(&parent).unwrap();
    assert_eq!(
        projection.span_id(),
        task.span_context().span_id().to_string()
    );
    assert_eq!(
        projection.parent_span_id().unwrap(),
        parent.span_id().to_string()
    );
    let request = global()
        .unwrap()
        .into_client(agent_otel::spans::SDK_REQUEST, &projection.context());
    assert_eq!(request.parent_span_id().unwrap(), projection.span_id());
    let remote = agent_otel::RequestContext::parse(&request.context().traceparent(), None).unwrap();
    assert!(
        global()
            .unwrap()
            .adopt_native(item, SpanKind::Internal, remote.span_context(), None)
            .is_none()
    );
    request.end();
    projection.end();
    assert!(!native::has_custom_tracing());
    native::install_tracing(opentelemetry_sdk::trace::SdkTracerProvider::builder().build())
        .unwrap();
    assert!(native::has_custom_tracing());
    assert!(mirror(&parent).is_none());
    assert!(
        native::install_tracing(opentelemetry_sdk::trace::SdkTracerProvider::builder().build())
            .is_err()
    );
    Ok(())
}
