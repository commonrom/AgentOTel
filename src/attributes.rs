//! Per-record scalar attributes, independent of OTLP and file formats.
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum AttributeValue {
    Text(String),
    Int(i64),
    Float(f64),
    Bool(bool),
}

impl From<&str> for AttributeValue {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}
impl From<String> for AttributeValue {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}
impl From<i64> for AttributeValue {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}
impl From<f64> for AttributeValue {
    fn from(value: f64) -> Self {
        Self::Float(value)
    }
}
impl From<bool> for AttributeValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

/// Last valid value wins. Blank keys and non-finite numbers are ignored so all
/// outputs observe the same data, including JSON which cannot represent NaN.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Attributes(BTreeMap<String, AttributeValue>);

impl Attributes {
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with(mut self, key: &str, value: impl Into<AttributeValue>) -> Self {
        self.insert(key, value);
        self
    }

    pub fn insert(&mut self, key: &str, value: impl Into<AttributeValue>) {
        let value = value.into();
        if key.trim().is_empty() || matches!(value, AttributeValue::Float(v) if !v.is_finite()) {
            return;
        }
        // A last line of defense for structured fields; free text must be safe at source.
        let normalized = key.to_ascii_lowercase().replace(['.', '-'], "_");
        let sensitive = normalized == "token"
            || normalized.ends_with("_token")
            || [
                "authorization",
                "cookie",
                "password",
                "secret",
                "access_token",
                "auth_token",
                "refresh_token",
                "api_key",
                "apikey",
                "private_key",
            ]
            .iter()
            .any(|part| normalized.contains(part));
        let value = if sensitive {
            AttributeValue::Text("[REDACTED]".into())
        } else {
            value
        };
        self.0.insert(key.to_owned(), value);
    }

    pub fn get(&self, key: &str) -> Option<&AttributeValue> {
        self.0.get(key)
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn iter(&self) -> impl Iterator<Item = (&String, &AttributeValue)> {
        self.0.iter()
    }
}
