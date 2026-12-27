//! Blocking HTTP client for the API, used by the CLI and the MCP bridge.
//!
//! Network errors: a request that never reached the server (connection refused, DNS) and a
//! `503 busy` reply are retried for every operation. A request that may have reached the
//! server (the connection broke while waiting for the reply) is retried only for reads and
//! `land`, because landing twice answers like the first land. Retries back off from 100 ms to
//! 2 s, `TREEYARD_RETRIES` times (default 6, about 6 s in total).

use anyhow::{Result, bail};
use serde_json::Value;
use std::sync::OnceLock;
use std::time::Duration;

/// Operations that change nothing on the server, plus `land` (idempotent by design).
const SAFE_TO_REPEAT: &[&str] = &[
    "status", "whoami", "read", "list", "tree", "blobs", "grep", "symbols", "outline", "blame", "diff", "log", "audit",
    "change", "changes", "reviews", "queue", "config", "tools", "events", "land",
];

/// The shared agent. With `TREEYARD_CA_FILE` it trusts that file for HTTPS; a file that cannot be
/// used is an error for every call, never a silent fallback.
fn agent() -> Result<&'static ureq::Agent> {
    static AGENT: OnceLock<std::result::Result<ureq::Agent, String>> = OnceLock::new();
    let a = AGENT.get_or_init(|| {
        crate::tls::agent_builder()
            .map(|b| b.timeout_connect(Duration::from_secs(5)).build())
            .map_err(|e| format!("{e:#}"))
    });
    match a {
        Ok(a) => Ok(a),
        Err(e) => bail!("{e}"),
    }
}

/// A number in [0, 1) that differs between threads and calls (no RNG crate needed).
fn jitter() -> f64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
    (h.finish() >> 11) as f64 / (1u64 << 53) as f64
}

fn retries() -> u32 {
    std::env::var("TREEYARD_RETRIES").ok().and_then(|v| v.parse().ok()).unwrap_or(6)
}

/// Calls `op` with the token from `TREEYARD_TOKEN`, if set.
pub fn call(url: &str, op: &str, params: Value) -> Result<Value> {
    let token = std::env::var("TREEYARD_TOKEN").ok().filter(|t| !t.is_empty());
    call_with(url, token.as_deref(), op, params)
}

enum Try {
    Done(Result<Value>),
    /// Retry; the text says why, for the final error.
    Again(String),
}

fn once(endpoint: &str, url: &str, token: Option<&str>, op: &str, params: &Value) -> Try {
    let agent = match agent() {
        Ok(a) => a,
        Err(e) => return Try::Done(Err(e)),
    };
    let mut req = agent.post(endpoint);
    if let Some(t) = token {
        req = req.set("Authorization", &format!("Bearer {t}"));
    }
    match req.send_json(params) {
        Ok(resp) => Try::Done(resp.into_json().map_err(Into::into)),
        Err(ureq::Error::Status(503, resp)) => {
            let body: Value = resp.into_json().unwrap_or(Value::Null);
            Try::Again(body["error"].as_str().unwrap_or("HTTP 503").to_string())
        }
        Err(ureq::Error::Status(code, resp)) => {
            let body: Value = resp.into_json().unwrap_or(Value::Null);
            Try::Done(match body["error"].as_str() {
                Some(msg) if code == 401 || code == 403 => Err(anyhow::anyhow!("HTTP {code}: {msg}")),
                Some(msg) => Err(anyhow::anyhow!("{msg}")),
                None => Err(anyhow::anyhow!("HTTP {code} from {endpoint}")),
            })
        }
        Err(ureq::Error::Transport(t)) => {
            let unsent = matches!(t.kind(), ureq::ErrorKind::ConnectionFailed | ureq::ErrorKind::Dns);
            if unsent || SAFE_TO_REPEAT.contains(&op) {
                Try::Again(format!("cannot reach treeyard at {url}: {t}"))
            } else {
                Try::Done(Err(anyhow::anyhow!(
                    "connection to treeyard at {url} broke during {op}; the server may have run it: \
                     check with `change` or `status` before you call it again ({t})"
                )))
            }
        }
    }
}

/// Calls `op` with an explicit token (None = no Authorization header).
pub fn call_with(url: &str, token: Option<&str>, op: &str, params: Value) -> Result<Value> {
    let endpoint = format!("{}/api/{op}", url.trim_end_matches('/'));
    let mut wait = Duration::from_millis(100);
    let n = retries();
    for attempt in 0..=n {
        match once(&endpoint, url, token, op, &params) {
            Try::Done(r) => return r,
            Try::Again(why) if attempt == n => bail!("{why} (gave up after {} retries)", n),
            Try::Again(_) => {
                // Full jitter: clients that were refused together do not retry together.
                std::thread::sleep(wait.mul_f64(0.5 + jitter()));
                wait = (wait * 2).min(Duration::from_secs(2));
            }
        }
    }
    unreachable!("the loop returns on its last attempt")
}
