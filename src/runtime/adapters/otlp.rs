//! OTLP/HTTP protobuf transport shared by remote subscribers. One request per homogeneous batch.
use super::settings::Destinations;
use super::transport::Transport;
use crate::runtime::dispatcher::Control;
use crate::runtime::{AttributeValue, Attributes, Level, Record, Signal};
use anyhow::{Result, ensure};
use opentelemetry_proto::tonic::{
    collector::{logs::v1::*, metrics::v1::*, trace::v1::*},
    common::v1::{AnyValue, KeyValue, any_value::Value},
    logs::v1::{LogRecord, ResourceLogs, ScopeLogs, SeverityNumber},
    metrics::v1::{
        AggregationTemporality, Gauge, Histogram, HistogramDataPoint, Metric, NumberDataPoint,
        ResourceMetrics, ScopeMetrics, Sum, metric, number_data_point,
    },
    resource::v1::Resource,
    trace::v1::{
        ResourceSpans, ScopeSpans, Span, Status,
        span::{Link, SpanKind},
        status::StatusCode,
    },
};
use std::sync::Arc;

fn encode_attributes(attrs: &Attributes) -> Vec<KeyValue> {
    attrs
        .iter()
        .map(|(key, value)| {
            let value = match value {
                AttributeValue::Text(s) => Value::StringValue(s.clone()),
                AttributeValue::Int(i) => Value::IntValue(*i),
                AttributeValue::Float(f) => Value::DoubleValue(*f),
                AttributeValue::Bool(b) => Value::BoolValue(*b),
            };
            KeyValue {
                key: key.clone(),
                value: Some(AnyValue { value: Some(value) }),
            }
        })
        .collect()
}

pub(super) struct OtlpExporter {
    transport: Transport,
    pub(super) config: Destinations,
    resource: Resource,
}

impl OtlpExporter {
    pub(super) fn new(config: Destinations, attrs: &Attributes) -> Self {
        let resource = Resource {
            attributes: encode_attributes(attrs),
            ..Default::default()
        };
        Self {
            transport: Transport::default(),
            config,
            resource,
        }
    }

    pub(super) fn export(&mut self, batch: &[Arc<Record>], control: &Control) -> Result<usize> {
        let rejected = match &batch[0].signal {
            Signal::Log { .. } => {
                let scope = ScopeLogs {
                    log_records: batch.iter().map(|r| encode_log(r)).collect(),
                    ..Default::default()
                };
                let resource = ResourceLogs {
                    resource: Some(self.resource.clone()),
                    scope_logs: vec![scope],
                    ..Default::default()
                };
                self.transport
                    .post::<ExportLogsServiceResponse>(
                        &self.config,
                        control,
                        "logs",
                        ExportLogsServiceRequest {
                            resource_logs: vec![resource],
                        },
                    )?
                    .partial_success
                    .map(|s| s.rejected_log_records)
            }
            Signal::Metric { .. } => {
                let scope = ScopeMetrics {
                    metrics: batch.iter().map(|r| encode_metric(r)).collect(),
                    ..Default::default()
                };
                let resource = ResourceMetrics {
                    resource: Some(self.resource.clone()),
                    scope_metrics: vec![scope],
                    ..Default::default()
                };
                self.transport
                    .post::<ExportMetricsServiceResponse>(
                        &self.config,
                        control,
                        "metrics",
                        ExportMetricsServiceRequest {
                            resource_metrics: vec![resource],
                        },
                    )?
                    .partial_success
                    .map(|s| s.rejected_data_points)
            }
            Signal::Span { .. } => {
                let scope = ScopeSpans {
                    spans: batch.iter().map(|r| encode_span(r)).collect(),
                    ..Default::default()
                };
                let resource = ResourceSpans {
                    resource: Some(self.resource.clone()),
                    scope_spans: vec![scope],
                    ..Default::default()
                };
                self.transport
                    .post::<ExportTraceServiceResponse>(
                        &self.config,
                        control,
                        "traces",
                        ExportTraceServiceRequest {
                            resource_spans: vec![resource],
                        },
                    )?
                    .partial_success
                    .map(|s| s.rejected_spans)
            }
        }
        .unwrap_or_default();
        ensure!(
            rejected >= 0 && rejected as usize <= batch.len(),
            "invalid OTLP partial rejection count"
        );
        Ok(batch.len() - rejected as usize)
    }
}

fn encode_log(r: &Record) -> LogRecord {
    let attributes = encode_attributes(&r.attributes);
    let Signal::Log {
        level,
        message,
        context,
        ..
    } = &r.signal
    else {
        unreachable!("dispatcher sent mixed signals")
    };
    let severity = match level {
        Level::Debug => SeverityNumber::Debug,
        Level::Info => SeverityNumber::Info,
        Level::Warn => SeverityNumber::Warn,
        Level::Error => SeverityNumber::Error,
    };
    LogRecord {
        attributes,
        trace_id: context
            .as_ref()
            .map(|c| c.trace_id().to_bytes().to_vec())
            .unwrap_or_default(),
        span_id: context
            .as_ref()
            .map(|c| c.span_id().to_bytes().to_vec())
            .unwrap_or_default(),
        time_unix_nano: r.time_ns,
        flags: context
            .as_ref()
            .map_or(0, |c| c.trace_flags().to_u8() as u32),
        severity_number: severity as i32,
        severity_text: level.as_str().to_owned(),
        body: Some(AnyValue {
            value: Some(Value::StringValue(message.clone())),
        }),
        ..Default::default()
    }
}
fn encode_metric(r: &Record) -> Metric {
    let attributes = encode_attributes(&r.attributes);
    let Signal::Metric {
        metric,
        value,
        start_ns,
    } = &r.signal
    else {
        unreachable!("dispatcher sent mixed signals")
    };
    use crate::{DURATION_BOUNDS_MS, MetricValue};
    let cumulative = AggregationTemporality::Cumulative as i32;
    let point = |n, start| NumberDataPoint {
        attributes: attributes.clone(),
        time_unix_nano: r.time_ns,
        start_time_unix_nano: start,
        value: Some(number_data_point::Value::AsInt(n)),
        ..Default::default()
    };
    let data = match value {
        MetricValue::Gauge(n) => metric::Data::Gauge(Gauge {
            data_points: vec![point(*n, 0)],
        }),
        MetricValue::Counter(n) => metric::Data::Sum(Sum {
            data_points: vec![point(*n, *start_ns)],
            aggregation_temporality: cumulative,
            is_monotonic: true,
        }),
        MetricValue::Histogram(d) => metric::Data::Histogram(Histogram {
            data_points: vec![HistogramDataPoint {
                attributes,
                time_unix_nano: r.time_ns,
                start_time_unix_nano: *start_ns,
                explicit_bounds: DURATION_BOUNDS_MS.to_vec(),
                bucket_counts: d.bucket_counts.to_vec(),
                count: d.count,
                sum: Some(d.sum),
                min: Some(d.min),
                max: Some(d.max),
                ..Default::default()
            }],
            aggregation_temporality: cumulative,
        }),
    };
    Metric {
        name: metric.name().to_owned(),
        unit: metric.unit().to_owned(),
        data: Some(data),
        ..Default::default()
    }
}
fn encode_span(r: &Record) -> Span {
    let attributes = encode_attributes(&r.attributes);
    let Signal::Span {
        operation,
        status,
        links,
        context,
        parent_id,
        kind,
        duration_ns,
    } = &r.signal
    else {
        unreachable!("dispatcher sent mixed signals")
    };
    use crate::SpanStatus;
    Span {
        status: match status {
            SpanStatus::Unset => None,
            SpanStatus::Ok => Some(Status {
                code: StatusCode::Ok as i32,
                ..Default::default()
            }),
            SpanStatus::Error => Some(Status {
                code: StatusCode::Error as i32,
                ..Default::default()
            }),
        },
        links: links
            .iter()
            .map(|sc| Link {
                trace_id: sc.trace_id().to_bytes().to_vec(),
                span_id: sc.span_id().to_bytes().to_vec(),
                trace_state: sc.trace_state().header(),
                flags: sc.trace_flags().to_u8() as u32,
                ..Default::default()
            })
            .collect(),
        attributes,
        name: operation.name().to_owned(),
        trace_id: context.trace_id().to_bytes().to_vec(),
        span_id: context.span_id().to_bytes().to_vec(),
        parent_span_id: parent_id
            .map(|id| id.to_bytes().to_vec())
            .unwrap_or_default(),
        kind: match kind {
            opentelemetry::trace::SpanKind::Client => SpanKind::Client,
            opentelemetry::trace::SpanKind::Server => SpanKind::Server,
            _ => SpanKind::Internal,
        } as i32,
        flags: context.trace_flags().to_u8() as u32,
        trace_state: context.trace_state().header(),
        start_time_unix_nano: r.time_ns,
        end_time_unix_nano: r.time_ns + duration_ns,
        ..Default::default()
    }
}
