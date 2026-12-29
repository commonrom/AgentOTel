//! Defense in depth, not a PII classifier. Keep untrusted payloads out of instrumentation.
use regex::Regex;
use std::sync::LazyLock;

pub(crate) const MASK: &str = "[REDACTED]";

fn credentials() -> Regex {
    Regex::new(r#"(?ix)
          \b(?:bearer|basic)\s+[^\s,;]+
        | \b(?:[a-z][a-z0-9+.-]*://)[^/\s@]+@
        | \b(?:authorization|cookie|password|passwd|secret|(?:access[._-]?|refresh[._-]?|auth[._-]?)?token|api[._-]?key|private[._-]?key)\b["']?\s*[:=]\s*[^\r\n]*
    "#).expect("fixed redaction expression")
}
static CREDENTIALS: LazyLock<Regex> = LazyLock::new(credentials);

pub(crate) fn sanitize(mut text: String, limit: usize) -> String {
    if text.len() > limit {
        text.truncate(text.floor_char_boundary(limit));
        text.shrink_to_fit();
    }
    if CREDENTIALS.is_match(&text) {
        CREDENTIALS.replace_all(&text, MASK).into_owned()
    } else {
        text
    }
}

pub(crate) fn protected(key: &str) -> bool {
    let normalized = key.to_ascii_lowercase().replace(['.', '-'], "_");
    normalized == "token"
        || normalized.ends_with("_token")
        || [
            "authorization",
            "cookie",
            "password",
            "passwd",
            "secret",
            "access_token",
            "auth_token",
            "refresh_token",
            "accesstoken",
            "authtoken",
            "refreshtoken",
            "api_key",
            "apikey",
            "private_key",
            "privatekey",
            "request_body",
            "response_body",
            "prompt_content",
            "message_content",
            "input_messages",
            "output_messages",
        ]
        .iter()
        .any(|part| normalized.contains(part))
}
