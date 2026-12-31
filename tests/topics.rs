#![cfg(feature = "topics")]
use agent_otel::topics::semconv::{
    CONVERSATION_ID, SessionSource, record_attributes, resource_attributes,
};
use agent_otel::topics::*;
use anyhow::Result;
use opentelemetry::KeyValue;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering::SeqCst},
};

// A production host owns one process runtime. Give each test an independent lifetime.
static TEST_PROCESS: Mutex<()> = Mutex::new(());
const RUN: TraceDef = TraceDef::new("demo.run");
const STEP: SpanDef = SpanDef::new("demo.step").kind(SpanKind::Client);
const CALLS: Counter = Counter::new("demo.calls", "{call}", &["result"]);
const LOAD: Gauge = Gauge::new("other.load", "1", &[]);
const TIME: Histogram = Histogram::new("demo.duration", "ms", &[]);

#[derive(Default, Clone)]
struct Capture(Arc<Mutex<Vec<Arc<Record>>>>);
impl Subscriber for Capture {
    fn accept(&self, record: Arc<Record>) {
        self.0.lock().unwrap().push(record);
    }
}
impl Capture {
    fn take(&self) -> Vec<Arc<Record>> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

fn builder() -> Result<Builder> {
    let mut b = Builder::new("example");
    b.register(RUN)?;
    b.register(STEP)?;
    b.register(CALLS)?;
    b.register(LOAD)?;
    b.register(TIME)?;
    Ok(b)
}

#[test]
fn declarations_are_frozen_qualified_and_checked_before_publication() -> Result<()> {
    let _guard = TEST_PROCESS.lock().unwrap();
    let mut b = builder()?;
    b.register(RUN)?;
    assert!(b.register(RUN.kind(SpanKind::Server)).is_err());
    b.register(STEP)?;
    b.register(CALLS)?;
    b.register(SpanDef::new("other.step"))?;
    assert!(b.register(SpanDef::new("demo.step")).is_err());
    assert!(
        b.register(Gauge::new("demo.calls", "{call}", &["result"]))
            .is_err()
    );
    assert!(
        b.register(Counter::new("demo.calls", "1", &["result"]))
            .is_err()
    );
    assert!(
        b.register(Counter::new("demo.calls", "{call}", &[]))
            .is_err()
    );
    assert!(
        b.register(Counter::new("demo.x", "1", &["a", "a"]))
            .is_err()
    );
    assert!(b.register(SpanDef::new("demo.*")).is_err());
    let events = Capture::default();
    for invalid in [
        "",
        "logs.*",
        "metrics..*",
        "metrics.*.x",
        "spans.x*",
        "unknown",
    ] {
        assert!(b.subscribe(invalid, Filter::all(), events.clone()).is_err());
    }
    b.subscribe("*", Filter::all(), events.clone())?;
    let otel = b.init()?;
    assert_eq!(otel.catalog().iter().count(), 6);
    assert!(otel.new(TraceDef::new("bad.trace")).is_err());
    assert!(otel.new(TraceDef::new("demo.step")).is_err());
    assert!(otel.new(RUN.kind(SpanKind::Server)).is_err());
    assert!(otel.metric.attr("user", "x").counter(CALLS, 1).is_err());
    assert!(
        otel.metric
            .counter(Counter::new("demo.calls", "1", &[]), 1)
            .is_err()
    );
    assert!(otel.metric.gauge(LOAD, f64::NAN).is_err());
    assert!(events.take().is_empty());
    otel.metric.histogram(TIME, 3.5)?;
    assert_eq!(events.take().len(), 1);
    let root = otel.new(RUN)?;
    assert!(root.start(SpanDef::new("demo.step")).is_err());
    assert!(root.start(SpanDef::new("demo.run")).is_err());
    assert!(events.take().is_empty());
    Ok(())
}

#[test]
fn one_root_across_processes() -> Result<()> {
    let _guard = TEST_PROCESS.lock().unwrap();
    let events = Capture::default();
    const WIRE: &str = "AGENT_OTEL_TEST_TRACEPARENT";
    if let Ok(wire) = std::env::var(WIRE) {
        // The receiving process has no root declaration and cannot create one by accident.
        const HANDLE: SpanDef = SpanDef::new("demo.handle").kind(SpanKind::Server);
        let mut b = Builder::new("receiver");
        b.register(HANDLE)?;
        b.subscribe("*", Filter::all(), events.clone())?;
        let otel = b.init()?;
        let parent = otel.context.init(&wire, None).unwrap();
        assert!(parent.identity().is_remote());
        let server = parent.start(HANDLE)?;
        assert_eq!(server.identity().trace_id(), parent.identity().trace_id());
        assert_ne!(server.identity().span_id(), parent.identity().span_id());
        server.end();
        let records = events.take();
        assert_eq!(records.len(), 1);
        let Signal::Span {
            parent_id: Some(id),
            ..
        } = &records[0].signal
        else {
            panic!("the receiver must emit a child span");
        };
        // Report the subscriber's observed IDs, not the input carrier.
        let trace_id = records[0].context.as_ref().unwrap().trace_id();
        assert!(record_attributes(&records[0], SessionSource::Omit).is_empty());
        println!("\ninstance {}", records[0].resource.service_instance_id);
        println!("continued {trace_id} parent {id}");
        return Ok(());
    }

    const INBOUND: TraceDef = TraceDef::new("demo.inbound").kind(SpanKind::Server);
    let mut b = Builder::new("origin");
    b.register(INBOUND)?;
    b.register(STEP)?;
    b.subscribe("*", Filter::all(), events.clone())?;
    let otel = b.init()?;
    let root = otel.new(INBOUND)?;
    let client = root.start(STEP)?;
    let wire = client.propagation().traceparent;
    let output = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", "one_root_across_processes", "--nocapture"])
        .env(WIRE, &wire)
        .output()?;
    assert!(output.status.success(), "{output:?}");
    let expected = format!(
        "continued {} parent {}",
        root.identity().trace_id(),
        client.identity().span_id()
    );
    let stdout = String::from_utf8(output.stdout)?;
    assert!(stdout.contains(&expected));
    let receiver = stdout
        .lines()
        .find_map(|line| line.strip_prefix("instance "))
        .unwrap();
    assert_ne!(
        uuid::Uuid::parse_str(receiver)?,
        otel.resource().service_instance_id
    );
    client.end();
    let parent = root.context();
    root.end();
    parent.start(STEP)?.end(); // A late sibling is still a child, not another root.

    let records = events.take();
    assert_eq!(records.len(), 3);
    let mut roots = 0;
    for r in records {
        assert_eq!(
            r.context.as_ref().unwrap().trace_id(),
            parent.identity().trace_id()
        );
        match &r.signal {
            Signal::Span {
                definition,
                parent_id: None,
                ..
            } => {
                roots += 1;
                assert_eq!(definition.name, "demo.inbound");
                assert_eq!(definition.kind, SpanKind::Server);
                assert_eq!(r.topic, "spans.demo.inbound");
                assert_eq!(r.context.as_ref(), Some(parent.identity()));
            }
            Signal::Span {
                parent_id: Some(id),
                ..
            } => assert_eq!(*id, parent.identity().span_id()),
            _ => panic!("a root must not produce an extra signal"),
        }
    }
    assert_eq!(roots, 1);
    Ok(())
}

#[test]
fn log_attrs_publish_at_the_terminal_call_only_and_do_not_leak() -> Result<()> {
    let _guard = TEST_PROCESS.lock().unwrap();
    let mut b = builder()?;
    let events = Capture::default();
    b.subscribe("logs", Filter::all(), events.clone())?;
    let otel = b.init()?;
    let mut ctx = otel.new(RUN)?;
    ctx.set_attribute("batch", 7);
    let pending = ctx.log.attr("user", "***").attr("account", "***5");
    drop(ctx.log.attr("unused", true));
    assert!(events.take().is_empty());
    pending.info("用户登录");
    ctx.log.warn("another message");
    otel.log.error("independent");
    let logs = events.take();
    assert_eq!(logs.len(), 3);
    assert!(
        matches!(&logs[0].signal, Signal::Log { level: Level::Info, message } if message == "用户登录")
    );
    assert_eq!(logs[0].attributes.len(), 2);
    assert_eq!(logs[0].attributes["user"], "***".into());
    assert_eq!(logs[0].attributes["account"], "***5".into());
    assert_eq!(logs[0].context.as_ref(), Some(ctx.identity()));
    assert_eq!(logs[1].context, logs[0].context);
    assert!(logs[1].attributes.is_empty());
    assert!(logs[2].context.is_none() && logs[2].trace.is_none());
    assert_eq!(logs[2].resource.journey_id, otel.resource().journey_id);
    Ok(())
}

#[test]
fn subscribers_separate_local_journey_conversation_and_metric_dimensions() -> Result<()> {
    let _guard = TEST_PROCESS.lock().unwrap();
    let mut b = builder()?;
    let events = Capture::default();
    b.subscribe("*", Filter::all(), events.clone())?;
    let otel = b.init()?;
    let id = otel.resource().service_instance_id.to_string();
    assert_eq!(
        resource_attributes(otel.resource()),
        [
            KeyValue::new("service.name", "example"),
            KeyValue::new("service.instance.id", id.clone()),
        ]
    );
    otel.log.info("ready");
    let mut root = otel.new(RUN)?;
    root.set_attribute(CONVERSATION_ID, "chat-a");
    root.log
        .attr(CONVERSATION_ID, "chat-a")
        .attr("attempt", 1)
        .info("turn");
    root.start(STEP)?.end(); // No implicit inheritance of business attributes.
    root.metric.attr("result", "ok").counter(CALLS, 1)?;
    root.end();
    let mut another = otel.new(RUN)?;
    another.set_attribute(CONVERSATION_ID, "chat-b");
    another.end();

    let items = events.take();
    assert_eq!(items.len(), 6);
    let client = |i: usize| record_attributes(&items[i], SessionSource::LocalJourney);
    let session = KeyValue::new("session.id", id);
    let chat = KeyValue::new("gen_ai.conversation.id", "chat-a");
    assert!(items[0].context.is_none());
    assert_eq!(client(0), std::slice::from_ref(&session));
    assert_eq!(
        client(1),
        [
            KeyValue::new("attempt", 1_i64),
            session.clone(),
            chat.clone()
        ]
    );
    assert_eq!(client(2), std::slice::from_ref(&session));
    assert_eq!(client(3), [KeyValue::new("result", "ok")]);
    assert_eq!(client(4), [session.clone(), chat.clone()]);
    assert_eq!(
        client(5),
        [session, KeyValue::new("gen_ai.conversation.id", "chat-b")]
    );
    assert_eq!(record_attributes(&items[4], SessionSource::Omit), [chat]);
    assert_eq!(items[4].attributes.len(), 1);
    assert_eq!(items[4].attributes[CONVERSATION_ID], "chat-a".into());
    Ok(())
}

#[test]
fn mapped_attributes_do_not_duplicate_or_override_managed_ids() -> Result<()> {
    let _guard = TEST_PROCESS.lock().unwrap();
    let mut b = builder()?;
    let events = Capture::default();
    b.subscribe("logs", Filter::all(), events.clone())?;
    let otel = b.init()?;
    otel.log
        .attr("session.id", "wrong")
        .attr("service.instance.id", "wrong")
        .attr("journey.id", "wrong")
        .attr("journey_id", "wrong")
        .attr(CONVERSATION_ID, "alias")
        .attr("gen_ai.conversation.id", "canonical")
        .info("both");
    otel.log.attr(CONVERSATION_ID, "  ").info("blank");
    otel.log.attr(CONVERSATION_ID, 42).info("not a string");
    let items = events.take();
    let chat = KeyValue::new("gen_ai.conversation.id", "canonical");
    assert_eq!(
        record_attributes(&items[0], SessionSource::LocalJourney),
        [
            KeyValue::new("session.id", otel.resource().journey_id.to_string()),
            chat.clone()
        ]
    );
    assert_eq!(record_attributes(&items[0], SessionSource::Omit), [chat]);
    assert!(record_attributes(&items[1], SessionSource::Omit).is_empty());
    assert!(record_attributes(&items[2], SessionSource::Omit).is_empty());
    Ok(())
}

#[test]
fn topic_first_then_short_circuit_and_shared_non_exclusive_handoff() -> Result<()> {
    let _guard = TEST_PROCESS.lock().unwrap();
    let mut b = builder()?;
    let all = Capture::default();
    let alerts = Capture::default();
    let counts = Capture::default();
    let exact = Capture::default();
    let evaluations = Arc::new(Mutex::new(Vec::new()));
    let test = |label, level| {
        let seen = evaluations.clone();
        Filter::new(move |r| {
            seen.lock().unwrap().push(label);
            matches!(r.signal, Signal::Log {level: current, ..} if current == level)
        })
    };
    let filter =
        (!test("info", Level::Info)).and(test("warn", Level::Warn).or(test("error", Level::Error)));
    b.subscribe("*", Filter::all(), all.clone())?;
    b.subscribe("logs", filter, alerts.clone())?;
    b.subscribe("metrics.demo.*", Filter::all(), counts.clone())?;
    b.subscribe("metrics.demo.calls", Filter::all(), exact.clone())?;
    let otel = b.init()?;
    otel.log.info("info");
    let ctx = otel.new(RUN)?;
    ctx.log.warn("warn");
    ctx.metric.attr("result", "ok").counter(CALLS, 1)?;
    otel.metric.gauge(LOAD, 0.25)?;
    ctx.end();
    let items = all.take();
    assert_eq!(items.len(), 5);
    let instance_id = otel.resource().service_instance_id;
    for record in &items {
        assert_eq!(record.resource.service_instance_id, instance_id);
        assert_eq!(record.resource.journey_id, instance_id);
    }
    assert_eq!(*evaluations.lock().unwrap(), ["info", "info", "warn"]);
    for (capture, index) in [(alerts, 1), (counts, 2), (exact, 2)] {
        let subset = capture.take();
        assert_eq!(subset.len(), 1);
        assert!(Arc::ptr_eq(&items[index], &subset[0]));
    }
    assert_eq!(items[2].context, items[1].context);
    assert_eq!(items[2].attributes.len(), 1);
    assert!(items[3].context.is_none());
    assert!(
        matches!(&items[4].signal, Signal::Span {definition, parent_id: None, ..} if definition == RUN.root())
    );
    Ok(())
}

#[test]
fn snapshots_cross_tasks_without_extending_or_reending_parent() -> Result<()> {
    let _guard = TEST_PROCESS.lock().unwrap();
    let mut b = builder()?;
    let events = Capture::default();
    b.subscribe("*", Filter::all(), events.clone())?;
    let otel = b.init()?;
    let first = otel.new(RUN)?;
    let second = otel.new(RUN)?;
    let parents = [first.context(), second.context()];
    assert_ne!(first.identity().trace_id(), second.identity().trace_id());
    first.end();
    drop(second);
    assert_eq!(events.take().len(), 2);
    tokio::runtime::Builder::new_current_thread()
        .build()?
        .block_on(async {
            let jobs = parents.clone().map(|parent| {
                tokio::spawn(async move {
                    let mut child = parent
                        .attr("request", parent.identity().trace_id().to_string())
                        .start(STEP)
                        .unwrap();
                    tokio::task::yield_now().await;
                    child.log.info("inside");
                    child.set_attribute("complete", true);
                    // No explicit end: dropping the local owner must publish exactly once.
                })
            });
            for job in jobs {
                job.await.unwrap();
            }
        });
    let items = events.take();
    assert_eq!(items.len(), 4);
    for parent in &parents {
        let id = parent.identity().trace_id();
        let related: Vec<_> = items
            .iter()
            .filter(|r| r.context.as_ref().unwrap().trace_id() == id)
            .collect();
        assert_eq!(related.len(), 2);
        assert_eq!(related[0].context, related[1].context);
        assert_eq!(related[1].trace, Some(RUN));
        assert_eq!(related[1].attributes["complete"], true.into());
        assert_eq!(related[1].attributes["request"], id.to_string().into());
        assert!(
            matches!(&related[1].signal, Signal::Span { definition, parent_id: Some(pid), .. } if definition.kind == SpanKind::Client && *pid == parent.identity().span_id())
        );
    }
    Ok(())
}

#[test]
fn propagation_is_independent_of_subscribers_sampling_and_journeys() -> Result<()> {
    let _guard = TEST_PROCESS.lock().unwrap();
    let (journey, wire, identity) = {
        let otel = builder()?.init()?; // no subscribers
        assert_eq!(
            otel.resource().journey_id,
            otel.resource().service_instance_id
        );
        let ctx = otel.new(RUN)?;
        (
            otel.resource().journey_id,
            ctx.propagation(),
            ctx.identity().clone(),
        )
    };
    let events = Capture::default();
    let mut b = builder()?;
    b.subscribe("spans.*", Filter::all(), events.clone())?;
    let otel = b.init()?;
    assert_ne!(journey, otel.resource().journey_id);
    assert!(otel.context.init("bad", None).is_none());
    let parent = otel.context.init(&wire.traceparent, None).unwrap();
    assert!(parent.identity().is_remote());
    assert_eq!(parent.propagation(), wire);
    let unsampled = format!("00-{}-{}-00", identity.trace_id(), identity.span_id());
    let remote = otel.context.init(&unsampled, Some("vendor=test")).unwrap();
    assert!(events.take().is_empty());
    let child = remote.start(STEP)?;
    assert_eq!(child.identity().trace_id(), identity.trace_id());
    assert_ne!(child.identity().span_id(), identity.span_id());
    assert!(!child.identity().is_remote() && !child.identity().is_sampled());
    assert_eq!(
        child.propagation().tracestate.as_deref(),
        Some("vendor=test")
    );
    child.end();
    let items = events.take();
    assert_eq!(items.len(), 1);
    let resource = &items[0].resource;
    assert_eq!(resource.journey_id, otel.resource().journey_id);
    assert_eq!(resource.service_instance_id, resource.journey_id);
    assert!(
        matches!(&items[0].signal, Signal::Span {parent_id: Some(id), ..} if *id == identity.span_id())
    );
    assert!(items[0].trace.is_none()); // no fabricated remote business declaration
    Ok(())
}

#[test]
fn failing_handoffs_do_not_stop_fanout_and_shutdown_follows_last_lease() -> Result<()> {
    let _guard = TEST_PROCESS.lock().unwrap();
    struct Notify(Arc<AtomicUsize>);
    impl Subscriber for Notify {
        fn accept(&self, _: Arc<Record>) {
            panic!("subscriber failed");
        }
        fn shutdown(&self) {
            self.0.fetch_add(1, SeqCst);
        }
    }
    let mut b = builder()?;
    let calls = Arc::new(AtomicUsize::new(0));
    let events = Capture::default();
    b.subscribe(
        "logs",
        Filter::new(|_| panic!("predicate failed")),
        Capture::default(),
    )?;
    b.subscribe("logs", Filter::all(), Notify(calls.clone()))?;
    b.subscribe("logs", Filter::all(), events.clone())?;
    let otel = b.init()?;
    let ctx = otel.new(RUN)?;
    drop(otel);
    assert!(builder()?.init().is_err());
    ctx.log.info("survived");
    assert_eq!(events.take().len(), 1);
    assert_eq!(calls.load(SeqCst), 0);
    ctx.end();
    assert_eq!(calls.load(SeqCst), 1);
    Ok(())
}

#[cfg(feature = "runtime")]
#[test]
fn cannot_run_both_apis_in_one_process() -> Result<()> {
    let _guard = TEST_PROCESS.lock().unwrap();
    let legacy = || {
        agent_otel::init(
            agent_otel::InitOptions::builder()
                .service_name("demo")
                .without_env()
                .build(),
        )
    };
    let old = legacy()?;
    assert!(builder()?.init().is_err());
    drop(old);
    let current = builder()?.init()?;
    assert!(legacy().is_err());
    drop(current);
    legacy()?.shutdown()?;
    Ok(())
}
