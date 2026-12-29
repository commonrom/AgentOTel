//! OTLP/HTTP protobuf transport shared by remote subscribers. One request per accepted record.
use super::settings::Destinations;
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
use prost::Message;
use reqwest::{blocking::Client, redirect::Policy};
use std::{io::Read, time::Duration};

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
    client: Option<Client>,
    pub(super) config: Destinations,
    resource: Resource,
}

impl OtlpExporter {
    pub(super) fn new(config: Destinations, service: &str, instance: &str) -> Self {
        let resource = Resource {
            attributes: encode_attributes(
                &Attributes::new()
                    .with("service.name", service)
                    .with("service.instance.id", instance),
            ),
            ..Default::default()
        };
        Self {
            client: None,
            config,
            resource,
        }
    }

    fn post<R: Message + Default>(&mut self, signal: &str, body: impl Message) -> Result<R> {
        let url = match signal {
            "logs" => &self.config.logs,
            "traces" => &self.config.traces,
            _ => &self.config.metrics,
        }
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("missing signal endpoint"))?;
        // Build and drop the blocking client on its worker, never inside the host's executor.
        if self.client.is_none() {
            let mut builder = Client::builder()
                .no_proxy()
                .redirect(Policy::none())
                .timeout(Duration::from_secs(3))
                .default_headers(self.config.headers.clone());
            if let Some(ca) = &self.config.ca {
                builder = builder.add_root_certificate(ca.clone());
            }
            self.client = Some(builder.build()?);
        }
        let response = self
            .client
            .as_ref()
            .expect("initialized")
            .post(url.clone())
            .header("Content-Type", "application/x-protobuf")
            .body(body.encode_to_vec())
            .send()
            .map_err(|e| e.without_url())?;
        ensure!(
            response.status() == 200,
            "{signal} returned HTTP {}",
            response.status().as_u16()
        );
        let mut bytes = Vec::new();
        response
            .take(65537)
            .read_to_end(&mut bytes)
            .map_err(|_| anyhow::anyhow!("OTLP response read failed"))?;
        ensure!(bytes.len() <= 65536, "oversized OTLP response");
        Ok(R::decode(&bytes[..])?)
    }

    pub(super) fn export(&mut self, r: &Record) -> Result<()> {
        let attributes = encode_attributes(&r.attributes);
        let rejected = match &r.signal {
            Signal::Log {
                level,
                message,
                context,
            } => {
                let severity = match level {
                    Level::Debug => SeverityNumber::Debug,
                    Level::Info => SeverityNumber::Info,
                    Level::Warn => SeverityNumber::Warn,
                    Level::Error => SeverityNumber::Error,
                };
                let log = LogRecord {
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
                };
                let scope = ScopeLogs {
                    log_records: vec![log],
                    ..Default::default()
                };
                let resource = ResourceLogs {
                    resource: Some(self.resource.clone()),
                    scope_logs: vec![scope],
                    ..Default::default()
                };
                self.post::<ExportLogsServiceResponse>(
                    "logs",
                    ExportLogsServiceRequest {
                        resource_logs: vec![resource],
                    },
                )?
                .partial_success
                .map(|s| s.rejected_log_records)
            }
            Signal::Metric {
                metric,
                value,
                start_ns,
            } => {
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
                let metric = Metric {
                    name: metric.name().to_owned(),
                    unit: metric.unit().to_owned(),
                    data: Some(data),
                    ..Default::default()
                };
                let scope = ScopeMetrics {
                    metrics: vec![metric],
                    ..Default::default()
                };
                let resource = ResourceMetrics {
                    resource: Some(self.resource.clone()),
                    scope_metrics: vec![scope],
                    ..Default::default()
                };
                self.post::<ExportMetricsServiceResponse>(
                    "metrics",
                    ExportMetricsServiceRequest {
                        resource_metrics: vec![resource],
                    },
                )?
                .partial_success
                .map(|s| s.rejected_data_points)
            }
            Signal::Span {
                operation,
                status,
                links,
                context,
                parent_id,
                kind,
                duration_ns,
            } => {
                use crate::SpanStatus;
                let span = Span {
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
                };
                let scope = ScopeSpans {
                    spans: vec![span],
                    ..Default::default()
                };
                let resource = ResourceSpans {
                    resource: Some(self.resource.clone()),
                    scope_spans: vec![scope],
                    ..Default::default()
                };
                self.post::<ExportTraceServiceResponse>(
                    "traces",
                    ExportTraceServiceRequest {
                        resource_spans: vec![resource],
                    },
                )?
                .partial_success
                .map(|s| s.rejected_spans)
            }
        };
        ensure!(rejected.unwrap_or(0) == 0, "receiver rejected record");
        Ok(())
    }
}
