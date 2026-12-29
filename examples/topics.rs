//! The application owns the declarations and subscriber. No adapter is installed by the library.
use agent_otel::topics::{
    Builder, Counter, Filter, Level, Record, Signal, SpanDef, SpanKind, TraceDef,
};
use std::sync::Arc;

mod trace {
    use super::*;
    pub const RUN: TraceDef = TraceDef::new("demo.run");
}
mod span {
    use super::*;
    pub const REQUEST: SpanDef = SpanDef::new("demo.request");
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
    builder.register(trace::RUN)?;
    builder.register(span::REQUEST)?;
    builder.register(span::LOOKUP)?;
    builder.register(metric::CALLS)?;
    builder.subscribe("*", Filter::all(), |r: Arc<Record>| {
        println!("all: {} {:?} {:?}", r.topic, r.signal, r.attributes)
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
        println!("alerts: {:?}", r.signal)
    })?;
    builder.subscribe("metrics.demo.*", Filter::all(), |r: Arc<Record>| {
        println!("counts: {:?}", r.signal)
    })?;

    let otel = builder.init()?;
    otel.log.info("ready");
    let ctx = otel.new(trace::RUN).attr("batch", 7).start(span::REQUEST)?;
    let (user, account) = ("example", "12345");
    ctx.log
        .attr("user", mask_user_name(user))
        .attr("account", mask_account(account))
        .info("用户登录");
    let lookup = ctx.start(span::LOOKUP)?;
    lookup.log.attr("attempt", 1).warn("cache miss");
    lookup
        .metric
        .attr("result", "miss")
        .counter(metric::CALLS, 1)?;
    lookup.end();
    ctx.end();
    Ok(())
}
