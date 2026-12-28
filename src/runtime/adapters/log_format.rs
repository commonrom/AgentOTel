use crate::runtime::{Attributes, Level, SpanContext};
use anyhow::{Result, bail};
use chrono::{DateTime, SecondsFormat};
use serde::Serialize;

pub(super) type Formatter = fn(&Line<'_>) -> Result<String>;

#[derive(Serialize)]
pub(super) struct Line<'a> {
    timestamp: String,
    service: &'a str,
    level: &'static str,
    message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    trace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    span_id: Option<String>,
    attributes: &'a Attributes,
}

impl<'a> Line<'a> {
    pub(super) fn new(
        service: &'a str,
        ns: u64,
        level: Level,
        message: &'a str,
        context: Option<&SpanContext>,
        attributes: &'a Attributes,
    ) -> Self {
        Self {
            timestamp: DateTime::from_timestamp_nanos(ns as i64)
                .to_rfc3339_opts(SecondsFormat::Millis, true),
            service,
            level: level.as_str(),
            message,
            trace_id: context.map(|c| c.trace_id().to_string()),
            span_id: context.map(|c| c.span_id().to_string()),
            attributes,
        }
    }
}

pub(super) fn select(extension: Option<&str>) -> Result<Formatter> {
    match extension {
        Some("log") => Ok(log),
        Some("txt") => Ok(text),
        Some("jsonl") => Ok(|line| Ok(serde_json::to_string(line)?)),
        _ => bail!("local log path must end in .log, .txt or .jsonl"),
    }
}

fn text(line: &Line<'_>) -> Result<String> {
    let body = line.message.replace('\r', "\\r").replace('\n', "\\n");
    let mut meta = serde_json::to_value(line)?;
    meta.as_object_mut()
        .expect("serialized struct")
        .remove("message");
    Ok(format!("{body}\t{meta}"))
}

fn log(line: &Line<'_>) -> Result<String> {
    Ok(format!(
        "{} [{}] {}",
        line.timestamp,
        line.level,
        text(line)?
    ))
}
