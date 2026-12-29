//! OTLP for existing durable queues. One call = one attempt: only the queue
//! may replay an envelope. Unlike the in-memory dispatcher this returns an ACK
//! before advancing the caller's checkpoint. Errors never contain request data.
use super::transport::retry_after;
use anyhow::{Result, ensure};
use opentelemetry_proto::tonic::collector::{
    logs::v1::ExportLogsServiceResponse, metrics::v1::ExportMetricsServiceResponse,
    trace::v1::ExportTraceServiceResponse,
};
use prost::Message;
use reqwest::{Certificate, Client, Url, header, redirect::Policy};
use std::{net::IpAddr, time::Duration};

const MAX_ACK: usize = 65536;

#[derive(Clone, Copy, Debug)]
pub enum Signal {
    Logs,
    Metrics,
    Traces,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// A retryable status or lost connection. No claim is made about receipt.
    Retry(Option<Duration>),
    /// Permanent failure; do not retry an invalid or ambiguous response.
    Rejected(&'static str),
}

#[derive(Clone)]
pub struct Destination {
    client: Client,
    logs: Url,
    metrics: Url,
    traces: Url,
}

impl Destination {
    /// All three URLs must belong to one origin. Cleartext is allowed only for
    /// numeric loopback endpoints without custom headers or certificates.
    pub fn new(
        logs: Url,
        metrics: Url,
        traces: Url,
        headers: &[(String, String)],
        roots: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<Self> {
        ensure!(!timeout.is_zero(), "missing OTLP timeout");
        let local = logs
            .host_str()
            .and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok())
            .is_some_and(|ip| ip.is_loopback());
        ensure!(
            logs.scheme() == "https"
                || (logs.scheme() == "http" && local && headers.is_empty() && roots.is_none()),
            "OTLP needs a secure origin"
        );
        for url in [&logs, &metrics, &traces] {
            ensure!(
                url.origin() == logs.origin()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none(),
                "unsafe OTLP destination"
            );
        }
        let mut defaults = header::HeaderMap::new();
        for (k, v) in headers {
            let key = header::HeaderName::try_from(k.as_str())
                .map_err(|_| anyhow::anyhow!("bad header name"))?;
            ensure!(
                !matches!(
                    key.as_str(),
                    "host"
                        | "content-type"
                        | "content-length"
                        | "connection"
                        | "transfer-encoding"
                        | "upgrade"
                        | "proxy-authorization"
                ),
                "reserved header"
            );
            let mut secret = header::HeaderValue::try_from(v)
                .map_err(|_| anyhow::anyhow!("bad header value"))?;
            secret.set_sensitive(true);
            ensure!(
                defaults.try_insert(key, secret)?.is_none(),
                "duplicate header"
            );
        }
        let mut config = Client::builder()
            .no_proxy()
            .timeout(timeout)
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .default_headers(defaults);
        if let Some(pem) = roots {
            let certificates = Certificate::from_pem_bundle(pem)?;
            ensure!(!certificates.is_empty(), "empty trust bundle");
            config = certificates
                .into_iter()
                .fold(config, |b, c| b.add_root_certificate(c));
        }
        Ok(Self {
            client: config.build()?,
            logs,
            metrics,
            traces,
        })
    }

    /// Send an already serialized, sanitized protobuf envelope. Returns the
    /// number of refused items in a successful response, not an accepted count.
    pub async fn submit(&self, signal: Signal, protobuf: Vec<u8>) -> Result<usize, Failure> {
        let url = match signal {
            Signal::Logs => &self.logs,
            Signal::Metrics => &self.metrics,
            Signal::Traces => &self.traces,
        };
        let mut reply = self
            .client
            .post(url.clone())
            .body(protobuf)
            .header(header::CONTENT_TYPE, "application/x-protobuf")
            .send()
            .await
            .map_err(|_| Failure::Retry(None))?;
        let code = reply.status();
        if code.is_server_error() || matches!(code.as_u16(), 408 | 429) {
            let delay = reply
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(retry_after)
                .map(|d| d.min(Duration::from_secs(3600)));
            return Err(Failure::Retry(delay));
        }
        if !code.is_success() {
            return Err(Failure::Rejected("OTLP request rejected"));
        }
        let json = reply
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.to_ascii_lowercase().starts_with("application/json"));
        let mut body = Vec::new();
        while let Some(chunk) = reply.chunk().await.map_err(|_| Failure::Retry(None))? {
            if chunk.len() > MAX_ACK - body.len() {
                return Err(Failure::Rejected("oversized OTLP response"));
            }
            body.extend_from_slice(&chunk);
        }
        signal
            .rejected(&body, json)
            .ok_or(Failure::Rejected("invalid OTLP response"))
    }
}

impl Signal {
    /// Decode an acknowledgement without logging any remote diagnostics.
    pub fn rejected(self, bytes: &[u8], json: bool) -> Option<usize> {
        if bytes.len() > MAX_ACK {
            return None;
        }
        if bytes.is_empty() {
            return Some(0);
        }
        if json || bytes.iter().find(|c| !c.is_ascii_whitespace()) == Some(&b'{') {
            let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
            let object = value.as_object()?;
            if object.contains_key("error")
                || matches!(object.get("success"),Some(v) if v.as_bool()!=Some(true))
            {
                return None;
            }
            let Some(status) = object.get("partialSuccess") else {
                return Some(0);
            };
            let key = match self {
                Self::Logs => "rejectedLogRecords",
                Self::Metrics => "rejectedDataPoints",
                Self::Traces => "rejectedSpans",
            };
            let partial = status.as_object()?;
            if partial
                .keys()
                .any(|k| k.starts_with("rejected") && k != key)
            {
                return None;
            }
            return match partial.get(key) {
                None => Some(0),
                Some(serde_json::Value::String(n)) => n.parse().ok(),
                Some(n) => usize::try_from(n.as_u64()?).ok(),
            };
        }
        let count = match self {
            Self::Logs => ExportLogsServiceResponse::decode(bytes)
                .ok()?
                .partial_success
                .map(|p| p.rejected_log_records),
            Self::Metrics => ExportMetricsServiceResponse::decode(bytes)
                .ok()?
                .partial_success
                .map(|p| p.rejected_data_points),
            Self::Traces => ExportTraceServiceResponse::decode(bytes)
                .ok()?
                .partial_success
                .map(|p| p.rejected_spans),
        };
        usize::try_from(count.unwrap_or_default()).ok()
    }
}
