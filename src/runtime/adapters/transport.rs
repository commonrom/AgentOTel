//! One transport per remote route. Retries reuse bytes, not a second encoding or subscription.
use super::settings::Destinations;
use crate::runtime::dispatcher::Control;
use anyhow::{Result, bail, ensure};
use prost::Message;
use reqwest::{blocking::Client, header::RETRY_AFTER, redirect::Policy};
use std::{
    io::Read,
    time::{Duration, Instant, SystemTime},
};

pub(super) struct Transport {
    client: Option<Client>,
    next: Instant,
}
impl Default for Transport {
    fn default() -> Self {
        Self {
            client: None,
            next: Instant::now(),
        }
    }
}
pub(super) fn retry_after(value: &str) -> Option<Duration> {
    if let Ok(seconds) = value.trim().parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    Some(
        httpdate::parse_http_date(value)
            .ok()?
            .duration_since(SystemTime::now())
            .unwrap_or_default(),
    )
}
impl Transport {
    pub(super) fn post<R: Message + Default>(
        &mut self,
        config: &Destinations,
        control: &Control,
        signal: &str,
        body: impl Message,
    ) -> Result<R> {
        let url = match signal {
            "logs" => &config.logs,
            "metrics" => &config.metrics,
            "traces" => &config.traces,
            _ => bail!("unknown signal"),
        }
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("missing signal endpoint"))?;
        if self.client.is_none() {
            let mut builder = Client::builder()
                .no_proxy()
                .redirect(Policy::none())
                .default_headers(config.headers.clone());
            if let Some(ca) = &config.ca {
                builder = builder.add_root_certificate(ca.clone());
            }
            self.client = Some(builder.build()?);
        }
        let client = self.client.as_ref().expect("transport initialized");
        let bytes = body.encode_to_vec();
        let limits = control.limits;
        for attempt in 0..=limits.max_retries {
            let timeout = control.before_request(self.next, attempt > 0)?;
            self.next = Instant::now() + Duration::from_secs(1) / limits.requests_per_second;
            let response = client
                .post(url.clone())
                .timeout(timeout)
                .header("Content-Type", "application/x-protobuf")
                .body(bytes.clone())
                .send();
            let retry = match response {
                Ok(response) if response.status() == 200 => {
                    let mut data = Vec::new();
                    response
                        .take(65537)
                        .read_to_end(&mut data)
                        .map_err(|_| anyhow::anyhow!("OTLP response read failed"))?;
                    ensure!(data.len() <= 65536, "oversized OTLP response");
                    return R::decode(data.as_slice())
                        .map_err(|_| anyhow::anyhow!("invalid OTLP response"));
                }
                Ok(response) => {
                    let code = response.status().as_u16();
                    ensure!(
                        matches!(code, 429 | 502 | 503 | 504) && attempt < limits.max_retries,
                        "{signal} returned HTTP {code}"
                    );
                    response
                        .headers()
                        .get(RETRY_AFTER)
                        .and_then(|h| h.to_str().ok())
                        .and_then(retry_after)
                }
                Err(err) => {
                    ensure!(
                        attempt < limits.max_retries
                            && (err.is_timeout() || err.is_connect() || err.is_request()),
                        "{signal} transport failed"
                    );
                    None
                }
            };
            let ceiling = (limits.retry_base_ms << attempt).min(10000);
            let backoff = Duration::from_millis(rand::random_range((ceiling / 2).max(1)..=ceiling));
            let wait = retry.unwrap_or_default().max(backoff);
            ensure!(
                wait <= Duration::from_secs(30),
                "Retry-After exceeds retry budget"
            );
            self.next = self.next.max(Instant::now() + wait);
        }
        bail!("retry budget exhausted")
    }
}
