//! The application owns the declarations and subscriber. No adapter is installed by the library.
use agent_otel::topics::{
    Builder, Counter, Filter, Level, Record, Signal, SpanDef, SpanKind, TraceDef,
    semconv::{self, CONVERSATION_ID, SessionSource},
};
use std::sync::Arc;

mod traces {
    use super::*;
    pub const RUN: TraceDef = TraceDef::new("demo.run");
}
mod spans {
    use super::*;
    pub const LOOKUP: SpanDef = SpanDef::new("demo.lookup").kind(SpanKind::Client);
}
mod metric {
    use super::*;
    pub const CALLS: Counter = Counter::new("demo.calls", "{call}", &["result"]);
}

// Redaction is application code, not a policy in the publisher.
fn mask_user_name(user: &str) -> String {
    "*".repeat(user.chars().count())
}
fn mask_account(account: &str) -> String {
    let last = account.chars().last().unwrap_or('*');
    format!("***{last}")
}

fn main() -> anyhow::Result<()> {
    let mut builder = Builder::new("demo");
    builder.register(traces::RUN)?;
    builder.register(spans::LOOKUP)?;
    builder.register(metric::CALLS)?;
    builder.subscribe("*", Filter::all(), |r: Arc<Record>| {
        // This subscriber represents a single-user client. A shared service uses Omit.
        let attrs = semconv::record_attributes(&r, SessionSource::LocalJourney);
        println!("all: {} {:?} {attrs:?}", r.topic, r.signal)
    })?;
    let warning = Filter::new(|r| {
        matches!(
            r.signal,
            Signal::Log {
                level: Level::Warn,
                ..
            }
        )
    });
    let error = Filter::new(|r| {
        matches!(
            r.signal,
            Signal::Log {
                level: Level::Error,
                ..
            }
        )
    });
    builder.subscribe("logs", warning.or(error), |r: Arc<Record>| {
        // A different subscriber can still use the local vocabulary.
        println!(
            "alerts: journey_id={} {:?}",
            r.resource.journey_id, r.signal
        )
    })?;
    builder.subscribe("metrics.demo.*", Filter::all(), |r: Arc<Record>| {
        println!("counts: {:?}", r.signal)
    })?;

    let otel = builder.init()?;
    println!(
        "resource: {:?}",
        semconv::resource_attributes(otel.resource())
    );
    otel.log.info("ready");
    let mut ctx = otel.new(traces::RUN)?;
    let conversation_id = "conversation-42";
    ctx.set_attribute(CONVERSATION_ID, conversation_id);
    ctx.set_attribute("batch", 7);
    let (user, account) = ("example", "12345");
    ctx.log
        .attr(CONVERSATION_ID, conversation_id)
        .attr("user", mask_user_name(user))
        .attr("account", mask_account(account))
        .info("用户登录");
    let lookup = ctx.start(spans::LOOKUP)?;
    lookup.log.attr("attempt", 1).warn("cache miss");
    lookup
        .metric
        .attr("result", "miss")
        .counter(metric::CALLS, 1)?;
    lookup.end();
    ctx.end();
    Ok(())
}
