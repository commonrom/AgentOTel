//! Validated limits. Queue size is in records, rotation in bytes, all times in milliseconds.
use anyhow::{Result, ensure};

#[derive(Clone, Copy, Debug)]
pub struct Delivery {
    pub queue_capacity: usize,
    pub batch_size: usize,
    pub batch_wait_ms: u64,
    pub request_timeout_ms: u64,
    pub shutdown_timeout_ms: u64,
    pub max_retries: u32,
    pub retry_base_ms: u64,
    pub requests_per_second: u32,
    pub rotate_bytes: u64,
    pub keep_files: usize,
}
impl Default for Delivery {
    fn default() -> Self {
        Self {
            queue_capacity: 128,
            batch_size: 32,
            batch_wait_ms: 10,
            request_timeout_ms: 2000,
            shutdown_timeout_ms: 5000,
            max_retries: 3,
            retry_base_ms: 50,
            requests_per_second: 100,
            rotate_bytes: 10 * 1024 * 1024,
            keep_files: 5,
        }
    }
}
impl Delivery {
    pub(super) fn validated(mut self, env: bool) -> Result<Self> {
        macro_rules! field {
            ($name:ident,$valid:expr) => {{
                let var = format!("CODEAGENT_OTEL_{}", stringify!($name).to_ascii_uppercase());
                if env && let Some(s) = super::setting(&var)? {
                    self.$name = s
                        .trim()
                        .parse()
                        .map_err(|_| anyhow::anyhow!("invalid {var}"))?;
                }
                ensure!(($valid).contains(&self.$name), "{var} out of range");
            }};
        }
        field!(queue_capacity, 1..=65536);
        field!(batch_size, 1..=512);
        field!(batch_wait_ms, 0..=5000);
        field!(request_timeout_ms, 10..=60000);
        field!(shutdown_timeout_ms, 10..=120000);
        field!(max_retries, 0..=8);
        field!(retry_base_ms, 1..=5000);
        field!(requests_per_second, 1..=100000);
        field!(rotate_bytes, 1..=1024 * 1024 * 1024 * 1024);
        field!(keep_files, 1..=100);
        Ok(self)
    }
}
