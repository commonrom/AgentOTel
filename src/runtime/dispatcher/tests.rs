use super::{Adapter, Dispatcher, Item, Subscription};
use crate::runtime::{Level, Record, Signal, metrics};
use anyhow::{Result, bail};
use std::sync::{Arc, Mutex, mpsc};

#[derive(Clone)]
struct Capture {
    records: Arc<Mutex<Vec<String>>>,
    subscription: fn(Item<'_>, &crate::Attributes) -> bool,
}

impl Capture {
    fn new(subscription: fn(Item<'_>, &crate::Attributes) -> bool) -> Self {
        Self {
            records: Arc::default(),
            subscription,
        }
    }
}

impl Adapter for Capture {
    fn subscription(&self) -> Subscription {
        Box::new(self.subscription)
    }

    fn deliver(&mut self, batch: &[Arc<Record>], _: &super::Control) -> Result<usize> {
        let r = &batch[0];
        let name = match &r.signal {
            Signal::Log { message, .. } => message.clone(),
            Signal::Metric { metric, .. } => metric.name().to_owned(),
            Signal::Span { operation, .. } => operation.name().to_owned(),
        };
        self.records.lock().unwrap().push(name);
        Ok(1)
    }
}

fn log(message: &str) -> Record {
    Record {
        time_ns: 1,
        attributes: Default::default(),
        signal: Signal::Log {
            level: Level::Info,
            context: None,
            #[cfg(feature = "local")]
            parent: None,
            message: message.into(),
        },
    }
}

#[test]
fn three_subscribers_can_share_20_out_of_99_without_first_match_winning() -> Result<()> {
    let mut dispatcher = Dispatcher::default();
    let names: Vec<_> = (1..=99).map(|i| format!("event.{i:02}")).collect();
    let a = Capture::new(|_, _| true);
    let b = Capture::new(|s, _| matches!(s, Item::Log { message, .. } if message <= "event.50"));
    let c = Capture::new(|s, _| matches!(s, Item::Log { message, .. } if message <= "event.20"));
    dispatcher.register("A", a.clone())?;
    dispatcher.register("B", b.clone())?;
    dispatcher.register("C", c.clone())?;
    for name in &names {
        dispatcher.publish(log(name));
    }
    dispatcher.finish()?;
    assert_eq!(*a.records.lock().unwrap(), names);
    assert_eq!(*b.records.lock().unwrap(), names[..50]);
    assert_eq!(*c.records.lock().unwrap(), names[..20]);
    Ok(())
}

#[test]
fn same_name_different_signals_and_empty_subscription_do_not_leak() -> Result<()> {
    let mut dispatcher = Dispatcher::default();
    dispatcher.register(
        "B",
        Capture::new(|s, _| matches!(s, Item::Log { message, .. } if message == "model.latency")),
    )?;
    dispatcher.register(
        "C",
        Capture::new(
            |s, _| matches!(s, Item::Metric(metric) if metric == metrics::MODEL_LATENCY.def),
        ),
    )?;
    dispatcher.register("none", Capture::new(|_, _| false))?;
    dispatcher.publish(log("model.latency"));
    dispatcher.publish(log("not-subscribed"));
    for value in 1..=2 {
        dispatcher.publish(Record {
            time_ns: 1,
            attributes: Default::default(),
            signal: Signal::Metric {
                metric: metrics::MODEL_LATENCY.def,
                value: crate::MetricValue::Gauge(value),
                start_ns: 0,
            },
        });
    }
    assert_eq!(dispatcher.finish()?, [("B", 1), ("C", 2), ("none", 0)]);
    Ok(())
}

#[test]
fn failure_is_reported_after_other_outputs_drain() -> Result<()> {
    struct Failing;
    impl Adapter for Failing {
        fn subscription(&self) -> Subscription {
            Box::new(|_, _| true)
        }
        fn deliver(&mut self, _: &[Arc<Record>], _: &super::Control) -> Result<usize> {
            bail!("offline")
        }
    }
    let mut dispatcher = Dispatcher::default();
    let good = Capture::new(|_, _| true);
    dispatcher.register("A", Failing)?;
    dispatcher.register("B", good.clone())?;
    dispatcher.publish(log("first"));
    dispatcher.publish(log("last"));
    assert!(
        dispatcher
            .finish()
            .unwrap_err()
            .to_string()
            .contains("A: offline")
    );
    assert_eq!(*good.records.lock().unwrap(), ["first", "last"]);
    Ok(())
}

#[test]
fn full_queue_does_not_block_other_routes() -> Result<()> {
    struct BlockOnce(Option<mpsc::Receiver<()>>);
    impl Adapter for BlockOnce {
        fn subscription(&self) -> Subscription {
            Box::new(|_, _| true)
        }
        fn deliver(&mut self, _: &[Arc<Record>], _: &super::Control) -> Result<usize> {
            if let Some(rx) = self.0.take() {
                rx.recv_timeout(std::time::Duration::from_secs(2))?;
            }
            Ok(1)
        }
    }
    let (release, blocked) = mpsc::channel();
    let mut dispatcher = Dispatcher::default();
    let fast = Capture::new(|s, _| matches!(s, Item::Log { message, .. } if message == "last"));
    dispatcher.register("slow", BlockOnce(Some(blocked)))?;
    dispatcher.register("fast", fast.clone())?;
    for _ in 0..130 {
        dispatcher.publish(log("fill"));
    }
    dispatcher.publish(log("last"));
    release.send(())?;
    let msg = dispatcher.finish().unwrap_err().to_string();
    assert!(msg.contains("slow:") && msg.contains("not queued"));
    assert_eq!(*fast.records.lock().unwrap(), ["last"]);
    Ok(())
}

#[test]
fn subscription_can_match_typed_attributes_without_filtering_other_subscribers() -> Result<()> {
    use crate::runtime::{AgentOTel, AttributeValue, Attributes};
    let mut dispatcher = Dispatcher::default();
    let all = Capture::new(|_, _| true);
    let misses = Capture::new(|signal, attrs| {
        matches!(signal, Item::Log { .. })
            && attrs.get("cache.hit") == Some(&AttributeValue::Bool(false))
    });
    dispatcher.register("all", all.clone())?;
    dispatcher.register("miss", misses.clone())?;
    let sdk = AgentOTel::new("test".into(), "test-1".into(), dispatcher);
    sdk.log
        .info_with("miss", Attributes::new().with("cache.hit", false));
    sdk.log
        .info_with("hit", Attributes::new().with("cache.hit", true));
    sdk.log
        .info_with("string", Attributes::new().with("cache.hit", "false"));
    sdk.log.info("unknown");
    sdk.finish()?;
    assert_eq!(
        *all.records.lock().unwrap(),
        ["miss", "hit", "string", "unknown"]
    );
    assert_eq!(*misses.records.lock().unwrap(), ["miss"]);
    Ok(())
}

#[test]
fn explicit_end_and_early_return_publish_each_span_once_with_its_final_attributes() -> Result<()> {
    use crate::{AgentOTel, AttributeValue, spans, traces};
    fn attempt(sdk: &AgentOTel) -> Result<()> {
        let mut root = sdk.trace.start(traces::AGENT_TURN);
        root.set_attribute("ok", true);
        let child = root.start_span_with(
            spans::MODEL_CALL,
            crate::Attributes::new().with("ok", false),
        );
        child.end();
        root.set_attribute("ok", false);
        bail!("model error")
    }
    let mut dispatcher = Dispatcher::default();
    let failures = Capture::new(|signal, attrs| {
        matches!(signal, Item::Span(_) | Item::Trace(_))
            && attrs.get("ok") == Some(&AttributeValue::Bool(false))
    });
    dispatcher.register("failures", failures.clone())?;
    let sdk = AgentOTel::new("test".into(), "test-1".into(), dispatcher);
    assert!(attempt(&sdk).is_err());
    sdk.finish()?;
    assert_eq!(
        *failures.records.lock().unwrap(),
        ["model.call", "agent.turn"]
    );
    Ok(())
}

#[test]
fn disjoint_shelf_50_30_19_matches_preview_without_writes_or_replay() -> Result<()> {
    let mut dispatcher = Dispatcher::default();
    let a = Capture::new(|s, _| matches!(s,Item::Log{message,..} if message<="event.50"));
    let b = Capture::new(
        |s, _| matches!(s,Item::Log{message,..} if message>"event.50" && message<="event.80"),
    );
    let c = Capture::new(|s, _| matches!(s,Item::Log{message,..} if message>"event.80"));
    for (name, subscriber) in [("A", &a), ("B", &b), ("C", &c)] {
        dispatcher.register(name, subscriber.clone())?;
    }
    assert!(dispatcher.register("A", c.clone()).is_err());
    let names: Vec<_> = (1..=99).map(|i| format!("event.{i:02}")).collect();
    for (i, name) in names.iter().enumerate() {
        let recipients = dispatcher.preview(
            Item::Log {
                level: Level::Info,
                message: name,
            },
            &Default::default(),
        );
        assert_eq!(
            recipients,
            [match i {
                0..50 => "A",
                50..80 => "B",
                _ => "C",
            }]
        );
    }
    for name in &names {
        dispatcher.publish(log(name));
    }
    assert_eq!(dispatcher.finish()?, [("A", 50), ("B", 30), ("C", 19)]);
    assert_eq!(*a.records.lock().unwrap(), names[..50]);
    assert_eq!(*b.records.lock().unwrap(), names[50..80]);
    assert_eq!(*c.records.lock().unwrap(), names[80..]);
    Ok(())
}

#[test]
fn subscription_inspects_typed_operations_not_just_signal_classes() -> Result<()> {
    let mut dispatcher = Dispatcher::default();
    let tools = Capture::new(|item, _| item == Item::Span(crate::spans::TOOL_CALL));
    dispatcher.register("tools", tools.clone())?;
    let host = crate::AgentOTel::new("test".into(), "node".into(), dispatcher);
    let turn = host.trace.start(crate::traces::AGENT_TURN);
    turn.start_span(crate::spans::MODEL_CALL).end();
    turn.start_span(crate::spans::TOOL_CALL).end();
    turn.end();
    host.log.info("tool.call");
    assert_eq!(host.finish()?, [("tools", 1)]);
    assert_eq!(*tools.records.lock().unwrap(), ["tool.call"]);
    Ok(())
}
