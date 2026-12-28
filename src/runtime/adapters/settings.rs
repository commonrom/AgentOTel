//! Parse the environment once. Destinations are full signal URLs, never inferred.
use super::setting;
use anyhow::{Result, anyhow, ensure};
use reqwest::{
    Certificate, Url,
    header::{AUTHORIZATION, HeaderMap, HeaderName, HeaderValue},
};
use std::{collections::BTreeMap, fs, net::IpAddr};

#[derive(Default)]
pub(super) struct Destinations {
    pub logs: Option<Url>,
    pub metrics: Option<Url>,
    pub traces: Option<Url>,
    pub headers: HeaderMap,
    pub ca: Option<Certificate>,
}

pub(super) fn enabled() -> Result<bool> {
    match setting("CODEAGENT_OTEL_ENABLED")?
        .as_deref()
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        None | Some("false" | "0") => Ok(false),
        Some("true" | "1") => Ok(true),
        _ => anyhow::bail!("CODEAGENT_OTEL_ENABLED must be true, false, 1 or 0"),
    }
}

fn endpoint(name: &str) -> Result<Option<Url>> {
    let Some(value) = setting(name)? else {
        return Ok(None);
    };
    let url = Url::parse(&value).map_err(|_| anyhow!("invalid {name}"))?;
    let loopback = url
        .host_str()
        .and_then(|h| h.trim_matches(['[', ']']).parse::<IpAddr>().ok())
        .is_some_and(|ip| ip.is_loopback());
    ensure!(
        url.scheme() == "https" || (url.scheme() == "http" && loopback),
        "{name} requires HTTPS except on numeric loopback"
    );
    ensure!(
        url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "{name} must not contain credentials, query or fragment"
    );
    Ok(Some(url))
}

fn parse_headers(raw: &str) -> Result<HeaderMap> {
    let entries: BTreeMap<String, String> = serde_json::from_str(raw)
        .map_err(|_| anyhow!("headers must be a JSON object of strings"))?;
    let mut headers = HeaderMap::new();
    for (key, value) in entries {
        let key = HeaderName::try_from(key).map_err(|_| anyhow!("invalid header name"))?;
        ensure!(
            !matches!(
                key.as_str(),
                "host"
                    | "connection"
                    | "content-length"
                    | "content-type"
                    | "transfer-encoding"
                    | "proxy-authorization"
                    | "upgrade"
            ),
            "reserved HTTP header"
        );
        let mut value =
            HeaderValue::try_from(value).map_err(|_| anyhow!("invalid header value"))?;
        value.set_sensitive(true);
        ensure!(
            headers.try_insert(key, value)?.is_none(),
            "duplicate header"
        );
    }
    Ok(headers)
}

impl Destinations {
    fn configure(mut self, prefix: &str) -> Result<Option<Self>> {
        if self.logs.is_none() && self.traces.is_none() && self.metrics.is_none() {
            return Ok(None);
        }
        let read = |suffix| setting(&format!("{prefix}_{suffix}"));
        let raw = match (read("HEADERS")?, read("HEADERS_FILE")?) {
            (Some(_), Some(_)) => anyhow::bail!("configure only one headers source"),
            (None, Some(path)) => Some(fs::read_to_string(path)?),
            (json, None) => json,
        };
        if let Some(raw) = raw {
            self.headers = parse_headers(&raw)?;
        }
        if let Some(token) = read("AUTH_TOKEN")? {
            ensure!(
                !self.headers.contains_key(AUTHORIZATION),
                "duplicate authorization config"
            );
            let mut value = HeaderValue::try_from(format!("Bearer {token}"))
                .map_err(|_| anyhow!("invalid bearer token"))?;
            value.set_sensitive(true);
            self.headers.insert(AUTHORIZATION, value);
        }
        if !self.headers.is_empty() {
            ensure!(
                [&self.logs, &self.traces, &self.metrics]
                    .into_iter()
                    .flatten()
                    .all(|url| url.scheme() == "https"),
                "custom headers and authentication require HTTPS"
            );
        }
        if let Some(path) = read("CA_FILE")? {
            self.ca = Some(Certificate::from_pem(&fs::read(path)?)?);
        }
        Ok(Some(self))
    }
}

pub(super) fn destinations() -> Result<(Option<Destinations>, Option<Destinations>)> {
    let full = Destinations {
        logs: endpoint("CODEAGENT_OTEL_LOGS_ENDPOINT")?,
        metrics: endpoint("CODEAGENT_OTEL_METRICS_ENDPOINT")?,
        traces: endpoint("CODEAGENT_OTEL_TRACES_ENDPOINT")?,
        ..Default::default()
    }
    .configure("CODEAGENT_OTEL")?;
    let model = Destinations {
        metrics: endpoint("CODEAGENT_OTEL_MODEL_METRICS_ENDPOINT")?,
        ..Default::default()
    }
    .configure("CODEAGENT_OTEL_MODEL")?;
    ensure!(
        full.is_some() || model.is_some(),
        "remote export enabled without an endpoint"
    );
    Ok((full, model))
}
