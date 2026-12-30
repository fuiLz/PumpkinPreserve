use axum::http::HeaderMap;
use hmac::{Hmac, KeyInit, Mac};
use rand::RngExt;
use sha2::Sha256;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

pub const SESSION_COOKIE_NAME: &str = "pumpkin_panel_session";
const SESSION_TTL_SECS: u64 = 12 * 60 * 60;
const PBKDF2_ITERATIONS: u32 = 100_000;
const MAX_FAILED_ATTEMPTS: u32 = 8;
const LOCKOUT_DURATION: Duration = Duration::from_secs(60);
const MAX_RATE_LIMIT_ENTRIES: usize = 4096;

struct RateLimitEntry {
    failures: u32,
    window_start: Instant,
}

pub struct AuthManager {
    token: Mutex<String>,
    password_hash: Mutex<String>,
    signing_key: [u8; 32],
    rate_limits: Mutex<HashMap<IpAddr, RateLimitEntry>>,
    bind_addr: SocketAddr,
    allow_remote: bool,
}

impl AuthManager {
    #[must_use]
    pub fn new(
        token: String,
        password_hash: String,
        bind_addr: SocketAddr,
        allow_remote: bool,
    ) -> Self {
        let mut signing_key = [0u8; 32];
        let mut rng = rand::rng();
        for byte in &mut signing_key {
            *byte = rng.random();
        }
        Self {
            token: Mutex::new(token),
            password_hash: Mutex::new(password_hash),
            signing_key,
            rate_limits: Mutex::new(HashMap::new()),
            bind_addr,
            allow_remote,
        }
    }

    pub fn update_password_hash(&self, new_hash: String) {
        *self
            .password_hash
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = new_hash;
    }

    #[must_use]
    pub fn has_password(&self) -> bool {
        !self
            .password_hash
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }

    /// Checks whether `ip` is currently rate-limited for failed login attempts.
    #[must_use]
    pub fn is_rate_limited(&self, ip: IpAddr) -> bool {
        let mut map = self
            .rate_limits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = map.get(&ip) {
            if entry.window_start.elapsed() >= LOCKOUT_DURATION {
                map.remove(&ip);
                return false;
            }
            return entry.failures >= MAX_FAILED_ATTEMPTS;
        }
        false
    }

    pub fn record_failure(&self, ip: IpAddr) {
        let mut map = self
            .rate_limits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        map.retain(|_, entry| {
            now.saturating_duration_since(entry.window_start) < LOCKOUT_DURATION
        });
        if !map.contains_key(&ip)
            && map.len() >= MAX_RATE_LIMIT_ENTRIES
            && let Some(oldest_ip) = map
                .iter()
                .min_by_key(|(_, entry)| entry.window_start)
                .map(|(addr, _)| *addr)
        {
            map.remove(&oldest_ip);
        }
        let entry = map.entry(ip).or_insert(RateLimitEntry {
            failures: 0,
            window_start: now,
        });
        entry.failures = entry.failures.saturating_add(1);
    }

    pub fn clear_failures(&self, ip: IpAddr) {
        self.rate_limits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&ip);
    }

    /// Verifies a submitted credential against either the configured PBKDF2 password hash
    /// or the random access token using constant-time comparison.
    #[must_use]
    pub fn verify_secret(&self, candidate: &str) -> bool {
        if candidate.is_empty() {
            return false;
        }
        let token = self
            .token
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if !token.is_empty() && bool::from(candidate.as_bytes().ct_eq(token.as_bytes())) {
            return true;
        }
        let hash = self
            .password_hash
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        !hash.is_empty() && verify_pbkdf2_password(candidate, &hash)
    }

    /// Issues an HMAC-SHA256 signed session token (`<exp_hex>.<sig_hex>`).
    #[must_use]
    pub fn create_session_cookie_value(&self) -> String {
        let exp = now_unix_secs().saturating_add(SESSION_TTL_SECS);
        let exp_hex = format!("{exp:x}");
        let sig = self.sign(exp_hex.as_bytes());
        format!("{exp_hex}.{}", hex::encode(sig))
    }

    #[must_use]
    pub fn verify_session_cookie_value(&self, value: &str) -> bool {
        let Some((exp_hex, sig_hex)) = value.split_once('.') else {
            return false;
        };
        let Ok(exp) = u64::from_str_radix(exp_hex, 16) else {
            return false;
        };
        if exp < now_unix_secs() {
            return false;
        }
        let Ok(provided_sig) = hex::decode(sig_hex) else {
            return false;
        };
        let expected_sig = self.sign(exp_hex.as_bytes());
        bool::from(provided_sig.as_slice().ct_eq(expected_sig.as_slice()))
    }

    #[must_use]
    pub fn is_authenticated(&self, headers: &HeaderMap) -> bool {
        if let Some(auth_header) = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            && let Some(bearer) = auth_header.strip_prefix("Bearer ")
            && self.verify_secret(bearer.trim())
        {
            return true;
        }
        if let Some(cookie_header) = headers
            .get(axum::http::header::COOKIE)
            .and_then(|v| v.to_str().ok())
        {
            for part in cookie_header.split(';') {
                let part = part.trim();
                if let Some(val) = part.strip_prefix(&format!("{SESSION_COOKIE_NAME}="))
                    && self.verify_session_cookie_value(val.trim())
                {
                    return true;
                }
            }
        }
        false
    }

    /// Guards against DNS rebinding and cross-site requests by checking `Host`, `Origin`, and `Referer`.
    #[must_use]
    pub fn validate_host_and_origin(&self, headers: &HeaderMap, is_mutating: bool) -> bool {
        let host_header = headers
            .get(axum::http::header::HOST)
            .and_then(|v| v.to_str().ok())
            .map(strip_port);

        if !self.allow_remote {
            let Some(host_only) = host_header else {
                return false;
            };
            if !is_loopback_host(host_only) {
                return false;
            }
        }
        if is_mutating {
            if let Some(origin_val) = headers.get(axum::http::header::ORIGIN) {
                let origin_host = origin_val.to_str().ok().map_or("", extract_url_host);
                if !self.is_allowed_source_host(origin_host, host_header) {
                    return false;
                }
            } else if headers.contains_key(axum::http::header::COOKIE)
                && !headers.contains_key(axum::http::header::AUTHORIZATION)
            {
                let Some(referer_val) = headers.get(axum::http::header::REFERER) else {
                    return false;
                };
                let referer_host = referer_val.to_str().ok().map_or("", extract_url_host);
                if !self.is_allowed_source_host(referer_host, host_header) {
                    return false;
                }
            }
        }
        let _ = self.bind_addr;
        true
    }

    fn is_allowed_source_host(&self, source_host: &str, host_header: Option<&str>) -> bool {
        if !self.allow_remote {
            return is_loopback_host(source_host);
        }
        if source_host.is_empty() {
            return false;
        }
        host_header.is_some_and(|host_only| source_host.eq_ignore_ascii_case(host_only))
    }

    fn sign(&self, msg: &[u8]) -> [u8; 32] {
        let Ok(mut mac) = HmacSha256::new_from_slice(&self.signing_key) else {
            return [0u8; 32];
        };
        mac.update(msg);
        let result = mac.finalize().into_bytes();
        let mut out = [0u8; 32];
        out.copy_from_slice(&result);
        out
    }
}

fn extract_url_host(url: &str) -> &str {
    let Some(after_scheme) = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
    else {
        return "";
    };
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    if authority.contains('@') {
        return "";
    }
    strip_port(authority)
}

fn strip_port(host: &str) -> &str {
    host.strip_prefix('[').map_or_else(
        || host.split(':').next().unwrap_or(""),
        |rest| rest.split(']').next().unwrap_or(""),
    )
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Computes PBKDF2-HMAC-SHA256 (RFC 2898) using only `hmac` + `sha2`.
fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let Ok(mut mac) = HmacSha256::new_from_slice(password) else {
        return [0u8; 32];
    };
    mac.update(salt);
    mac.update(&1u32.to_be_bytes());
    let mut u = [0u8; 32];
    u.copy_from_slice(&mac.finalize().into_bytes());
    let mut out = u;
    for _ in 1..iterations {
        let Ok(mut inner) = HmacSha256::new_from_slice(password) else {
            return [0u8; 32];
        };
        inner.update(&u);
        u.copy_from_slice(&inner.finalize().into_bytes());
        for (o, b) in out.iter_mut().zip(u.iter()) {
            *o ^= *b;
        }
    }
    out
}

/// Hashes a user password into `pbkdf2_sha256$<iters>$<salt_hex>$<hash_hex>`.
#[must_use]
pub fn hash_pbkdf2_password(password: &str) -> String {
    let mut salt = [0u8; 16];
    let mut rng = rand::rng();
    for b in &mut salt {
        *b = rng.random();
    }
    let derived = pbkdf2_hmac_sha256(password.as_bytes(), &salt, PBKDF2_ITERATIONS);
    format!(
        "pbkdf2_sha256${PBKDF2_ITERATIONS}${}${}",
        hex::encode(salt),
        hex::encode(derived)
    )
}

#[must_use]
pub fn verify_pbkdf2_password(password: &str, encoded: &str) -> bool {
    let mut parts = encoded.split('$');
    let Some("pbkdf2_sha256") = parts.next() else {
        return false;
    };
    let Ok(iters) = parts.next().unwrap_or_default().parse::<u32>() else {
        return false;
    };
    if iters == 0 || iters > 1_000_000 {
        return false;
    }
    let Ok(salt) = hex::decode(parts.next().unwrap_or_default()) else {
        return false;
    };
    let Ok(expected) = hex::decode(parts.next().unwrap_or_default()) else {
        return false;
    };
    if parts.next().is_some() || expected.len() != 32 {
        return false;
    }
    let actual = pbkdf2_hmac_sha256(password.as_bytes(), &salt, iters);
    bool::from(actual.as_slice().ct_eq(expected.as_slice()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use std::net::{Ipv4Addr, SocketAddr};

    #[test]
    fn pbkdf2_hash_and_verify_roundtrip() {
        let encoded = hash_pbkdf2_password("super-secret-123");
        assert!(verify_pbkdf2_password("super-secret-123", &encoded));
        assert!(!verify_pbkdf2_password("wrong-password", &encoded));
    }

    #[test]
    fn session_cookie_and_host_origin_checks() {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25590);
        let auth = AuthManager::new("tok12345".into(), String::new(), addr, false);
        assert!(auth.verify_secret("tok12345"));
        assert!(!auth.verify_secret("bad"));

        let cookie = auth.create_session_cookie_value();
        assert!(auth.verify_session_cookie_value(&cookie));
        assert!(!auth.verify_session_cookie_value("0.deadbeef"));

        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::HOST,
            HeaderValue::from_static("127.0.0.1:25590"),
        );
        headers.insert(
            axum::http::header::ORIGIN,
            HeaderValue::from_static("http://127.0.0.1:25590"),
        );
        assert!(auth.validate_host_and_origin(&headers, true));

        headers.insert(
            axum::http::header::ORIGIN,
            HeaderValue::from_static("https://evil.example"),
        );
        assert!(!auth.validate_host_and_origin(&headers, true));
    }

    #[test]
    fn rate_limit_blocks_after_max_failures() {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25590);
        let auth = AuthManager::new("tok".into(), String::new(), addr, false);
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        for _ in 0..MAX_FAILED_ATTEMPTS {
            assert!(!auth.is_rate_limited(ip));
            auth.record_failure(ip);
        }
        assert!(auth.is_rate_limited(ip));
        auth.clear_failures(ip);
        assert!(!auth.is_rate_limited(ip));
    }

    #[test]
    fn local_mode_rejects_missing_host_header() {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25590);
        let auth = AuthManager::new("tok".into(), String::new(), addr, false);
        let headers = HeaderMap::new();
        assert!(!auth.validate_host_and_origin(&headers, false));
        assert!(!auth.validate_host_and_origin(&headers, true));
    }

    #[test]
    fn remote_mode_requires_origin_matching_host() {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 25590);
        let auth = AuthManager::new("tok".into(), String::new(), addr, true);

        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::HOST,
            HeaderValue::from_static("panel.example.com:25590"),
        );
        headers.insert(
            axum::http::header::ORIGIN,
            HeaderValue::from_static("https://panel.example.com:25590"),
        );
        assert!(auth.validate_host_and_origin(&headers, true));

        headers.insert(
            axum::http::header::ORIGIN,
            HeaderValue::from_static("https://PANEL.EXAMPLE.COM"),
        );
        assert!(auth.validate_host_and_origin(&headers, true));

        headers.insert(
            axum::http::header::ORIGIN,
            HeaderValue::from_static("https://evil.example"),
        );
        assert!(!auth.validate_host_and_origin(&headers, true));

        headers.remove(axum::http::header::HOST);
        headers.insert(
            axum::http::header::ORIGIN,
            HeaderValue::from_static("https://panel.example.com"),
        );
        assert!(!auth.validate_host_and_origin(&headers, true));
    }

    #[test]
    fn rate_limits_prunes_expired_and_bounds_size() {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25590);
        let auth = AuthManager::new("tok".into(), String::new(), addr, false);

        let expired_ip = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1));
        {
            let mut map = auth
                .rate_limits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(old_time) = Instant::now().checked_sub(LOCKOUT_DURATION + Duration::from_secs(5))
            {
                map.insert(
                    expired_ip,
                    RateLimitEntry {
                        failures: MAX_FAILED_ATTEMPTS,
                        window_start: old_time,
                    },
                );
            }
        }

        auth.record_failure(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 2)));
        let map = auth
            .rate_limits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(!map.contains_key(&expired_ip));
        drop(map);

        let total = u32::try_from(MAX_RATE_LIMIT_ENTRIES).unwrap() + 32;
        for i in 0..total {
            let ip = IpAddr::V4(Ipv4Addr::from(0x0a00_0000u32 + i));
            auth.record_failure(ip);
        }

        let len = auth
            .rate_limits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        assert_eq!(len, MAX_RATE_LIMIT_ENTRIES);
    }

    #[test]
    fn cookie_mutating_requires_origin_or_referer_but_bearer_does_not() {
        let local_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25590);
        let local_auth = AuthManager::new("tok".into(), String::new(), local_addr, false);

        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::HOST,
            HeaderValue::from_static("127.0.0.1:25590"),
        );
        headers.insert(
            axum::http::header::COOKIE,
            HeaderValue::from_static("pumpkin_panel_session=abc.def"),
        );
        assert!(!local_auth.validate_host_and_origin(&headers, true));
        assert!(local_auth.validate_host_and_origin(&headers, false));

        headers.insert(
            axum::http::header::REFERER,
            HeaderValue::from_static("http://127.0.0.1:25590/dashboard"),
        );
        assert!(local_auth.validate_host_and_origin(&headers, true));

        headers.insert(
            axum::http::header::REFERER,
            HeaderValue::from_static("https://evil.example/csrf"),
        );
        assert!(!local_auth.validate_host_and_origin(&headers, true));

        headers.remove(axum::http::header::REFERER);
        headers.insert(
            axum::http::header::ORIGIN,
            HeaderValue::from_static("http://127.0.0.1:25590"),
        );
        assert!(local_auth.validate_host_and_origin(&headers, true));

        let mut bearer_headers = HeaderMap::new();
        bearer_headers.insert(
            axum::http::header::HOST,
            HeaderValue::from_static("127.0.0.1:25590"),
        );
        bearer_headers.insert(
            axum::http::header::AUTHORIZATION,
            HeaderValue::from_static("Bearer tok"),
        );
        assert!(local_auth.validate_host_and_origin(&bearer_headers, true));

        bearer_headers.insert(
            axum::http::header::ORIGIN,
            HeaderValue::from_static("https://evil.example"),
        );
        assert!(!local_auth.validate_host_and_origin(&bearer_headers, true));

        let remote_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 25590);
        let remote_auth = AuthManager::new("tok".into(), String::new(), remote_addr, true);
        let mut remote_headers = HeaderMap::new();
        remote_headers.insert(
            axum::http::header::HOST,
            HeaderValue::from_static("panel.example.com:25590"),
        );
        remote_headers.insert(
            axum::http::header::COOKIE,
            HeaderValue::from_static("pumpkin_panel_session=abc.def"),
        );
        assert!(!remote_auth.validate_host_and_origin(&remote_headers, true));

        remote_headers.insert(
            axum::http::header::REFERER,
            HeaderValue::from_static("https://panel.example.com:25590/settings"),
        );
        assert!(remote_auth.validate_host_and_origin(&remote_headers, true));
    }
}
