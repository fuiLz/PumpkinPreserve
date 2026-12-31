use axum::http::HeaderMap;
use hmac::{Hmac, KeyInit, Mac};
use rand::Rng;
use sha2::Sha256;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

pub const SESSION_COOKIE_NAME: &str = "pumpkin_panel_session";
pub const SESSION_TTL_SECS: u64 = 12 * 60 * 60;

const PBKDF2_ITERATIONS: u32 = 210_000;
const MIN_PBKDF2_ITERATIONS: u32 = 10_000;
const MAX_PBKDF2_ITERATIONS: u32 = 1_000_000;
const MIN_SALT_BYTES: usize = 16;
const MAX_PASSWORD_BYTES: usize = 1024;
const ACCESS_TOKEN_LEN: usize = 40;
const SESSION_ID_BYTES: usize = 16;

const MAX_FAILED_ATTEMPTS: u32 = 8;
const LOCKOUT_DURATION: Duration = Duration::from_secs(60);
const MAX_RATE_LIMIT_ENTRIES: usize = 4096;
const MAX_REVOKED_SESSIONS: usize = 4096;

const SESSION_SIGNING_DOMAIN: &[u8] = b"pumpkin-panel-session-v2:";
const SECRET_COMPARE_DOMAIN: &[u8] = b"pumpkin-panel-ct-eq:";
const ACCESS_TOKEN_CHARSET: &[u8] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

struct RateLimitEntry {
    failures: u32,
    window_start: Instant,
    locked_until: Option<Instant>,
}

pub struct AuthManager {
    token: Mutex<String>,
    password_hash: Mutex<String>,
    signing_key: Mutex<[u8; 32]>,
    revoked_sessions: Mutex<HashMap<[u8; SESSION_ID_BYTES], u64>>,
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
        fill_csprng_bytes(&mut signing_key);
        Self {
            token: Mutex::new(token),
            password_hash: Mutex::new(password_hash),
            signing_key: Mutex::new(signing_key),
            revoked_sessions: Mutex::new(HashMap::new()),
            rate_limits: Mutex::new(HashMap::new()),
            bind_addr,
            allow_remote,
        }
    }

    /// Updates the configured password hash and invalidates all previously issued sessions.
    pub fn update_password_hash(&self, new_hash: String) {
        *self
            .password_hash
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = new_hash;
        self.revoke_all_sessions();
    }

    /// Replaces the access token and invalidates all previously issued sessions.
    pub fn update_access_token(&self, new_token: String) {
        *self
            .token
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = new_token;
        self.revoke_all_sessions();
    }

    /// Generates a new CSPRNG access token, installs it, invalidates all existing sessions,
    /// and returns the new token for persistence.
    #[must_use]
    pub fn rotate_access_token(&self) -> String {
        let new_token = generate_access_token();
        self.update_access_token(new_token.clone());
        new_token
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
        self.rate_limit_remaining(ip).is_some()
    }

    /// Returns the remaining lockout duration for `ip`, if currently locked out.
    #[must_use]
    pub fn rate_limit_remaining(&self, ip: IpAddr) -> Option<Duration> {
        let mut map = self
            .rate_limits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        let entry = map.get(&ip)?;
        if let Some(until) = entry.locked_until {
            if now < until {
                return Some(until.saturating_duration_since(now));
            }
            map.remove(&ip);
            return None;
        }
        if now.saturating_duration_since(entry.window_start) >= LOCKOUT_DURATION {
            map.remove(&ip);
            return None;
        }
        if entry.failures >= MAX_FAILED_ATTEMPTS {
            let remaining = LOCKOUT_DURATION
                .saturating_sub(now.saturating_duration_since(entry.window_start));
            return (!remaining.is_zero()).then_some(remaining);
        }
        None
    }

    pub fn record_failure(&self, ip: IpAddr) {
        let mut map = self
            .rate_limits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        map.retain(|_, entry| is_rate_limit_entry_active(entry, now));

        if !map.contains_key(&ip) && map.len() >= MAX_RATE_LIMIT_ENTRIES {
            let evict_ip = map
                .iter()
                .filter(|(_, entry)| entry.locked_until.is_none_or(|until| now >= until))
                .min_by_key(|(_, entry)| entry.window_start)
                .or_else(|| map.iter().min_by_key(|(_, entry)| entry.window_start))
                .map(|(addr, _)| *addr);
            if let Some(target) = evict_ip {
                map.remove(&target);
            }
        }

        let entry = map.entry(ip).or_insert(RateLimitEntry {
            failures: 0,
            window_start: now,
            locked_until: None,
        });
        if entry.locked_until.is_none()
            && now.saturating_duration_since(entry.window_start) >= LOCKOUT_DURATION
        {
            entry.failures = 0;
            entry.window_start = now;
        }
        entry.failures = entry.failures.saturating_add(1);
        if entry.failures >= MAX_FAILED_ATTEMPTS {
            entry.locked_until = Some(now + LOCKOUT_DURATION);
        }
    }

    pub fn clear_failures(&self, ip: IpAddr) {
        self.rate_limits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&ip);
    }

    /// Verifies a submitted credential against either the configured access token
    /// (constant-time, length-hiding) or the PBKDF2-HMAC-SHA256 password hash.
    #[must_use]
    pub fn verify_secret(&self, candidate: &str) -> bool {
        if candidate.is_empty() || candidate.len() > MAX_PASSWORD_BYTES {
            return false;
        }
        let token = self
            .token
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if !token.is_empty() && self.constant_time_str_eq(candidate, &token) {
            return true;
        }
        let hash = self
            .password_hash
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        !hash.is_empty() && verify_pbkdf2_password(candidate, &hash)
    }

    /// Issues an HMAC-SHA256 signed session token (`<sid_hex>.<exp_hex>.<sig_hex>`)
    /// with a 128-bit CSPRNG session identifier.
    #[must_use]
    pub fn create_session_cookie_value(&self) -> String {
        self.create_session_cookie_value_at(now_unix_secs(), SESSION_TTL_SECS)
    }

    fn create_session_cookie_value_at(&self, now_secs: u64, ttl_secs: u64) -> String {
        let mut sid = [0u8; SESSION_ID_BYTES];
        fill_csprng_bytes(&mut sid);
        let exp = now_secs.saturating_add(ttl_secs);
        let payload = format!("{}.{exp:x}", hex::encode(sid));
        let sig = self.sign(SESSION_SIGNING_DOMAIN, payload.as_bytes());
        format!("{payload}.{}", hex::encode(sig))
    }

    #[must_use]
    pub fn verify_session_cookie_value(&self, value: &str) -> bool {
        self.parse_and_verify_session(value, now_unix_secs())
            .is_some()
    }

    fn parse_and_verify_session(
        &self,
        value: &str,
        now_secs: u64,
    ) -> Option<([u8; SESSION_ID_BYTES], u64)> {
        let mut parts = value.split('.');
        let sid_hex = parts.next()?;
        let exp_hex = parts.next()?;
        let sig_hex = parts.next()?;
        if parts.next().is_some() {
            return None;
        }
        if sid_hex.len() != SESSION_ID_BYTES * 2
            || sig_hex.len() != 64
            || exp_hex.is_empty()
            || exp_hex.len() > 16
        {
            return None;
        }
        let sid_vec = hex::decode(sid_hex).ok()?;
        let sid: [u8; SESSION_ID_BYTES] = sid_vec.try_into().ok()?;
        let exp = u64::from_str_radix(exp_hex, 16).ok()?;
        if exp <= now_secs {
            return None;
        }
        let provided_sig = hex::decode(sig_hex).ok()?;
        if provided_sig.len() != 32 {
            return None;
        }
        let payload = format!("{sid_hex}.{exp_hex}");
        let expected_sig = self.sign(SESSION_SIGNING_DOMAIN, payload.as_bytes());
        if !bool::from(provided_sig.as_slice().ct_eq(expected_sig.as_slice())) {
            return None;
        }

        let revoked = {
            let mut map = self
                .revoked_sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if map.len() > MAX_REVOKED_SESSIONS / 2 {
                map.retain(|_, &mut entry_exp| entry_exp > now_secs);
            }
            map.contains_key(&sid)
        };
        if revoked {
            return None;
        }

        Some((sid, exp))
    }

    /// Revokes a specific session cookie value server-side so it can no longer be replayed.
    ///
    /// Returns `true` if a valid active session was revoked.
    #[must_use]
    pub fn revoke_session_cookie_value(&self, value: &str) -> bool {
        let now = now_unix_secs();
        let Some((sid, exp)) = self.parse_and_verify_session(value, now) else {
            return false;
        };
        let overflow = {
            let mut map = self
                .revoked_sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.retain(|_, &mut entry_exp| entry_exp > now);
            if map.len() >= MAX_REVOKED_SESSIONS && !map.contains_key(&sid) {
                true
            } else {
                map.insert(sid, exp);
                false
            }
        };
        if overflow {
            // Bounded-memory fail-closed guarantee: rotating the signing key invalidates
            // every active session (including `sid`) without unbounded revocation memory.
            self.revoke_all_sessions();
        }
        true
    }

    /// Extracts and revokes any active session cookie present in `headers`.
    #[must_use]
    pub fn revoke_session_from_headers(&self, headers: &HeaderMap) -> bool {
        let mut revoked_any = false;
        for val in extract_session_cookies(headers) {
            if self.revoke_session_cookie_value(val) {
                revoked_any = true;
            }
        }
        revoked_any
    }

    /// Rotates the HMAC signing key and clears the revocation list, immediately invalidating
    /// every session issued before this call.
    pub fn revoke_all_sessions(&self) {
        let mut new_key = [0u8; 32];
        fill_csprng_bytes(&mut new_key);
        *self
            .signing_key
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = new_key;
        self.revoked_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    /// Rotates a valid session token: revokes `current_value` and issues a new session token.
    #[must_use]
    pub fn rotate_session_cookie_value(&self, current_value: &str) -> Option<String> {
        if !self.revoke_session_cookie_value(current_value) {
            return None;
        }
        Some(self.create_session_cookie_value())
    }

    /// Rotates the active session cookie found in `headers`, revoking the old session.
    #[must_use]
    pub fn rotate_session_from_headers(&self, headers: &HeaderMap) -> Option<String> {
        for val in extract_session_cookies(headers) {
            if let Some(rotated) = self.rotate_session_cookie_value(val) {
                return Some(rotated);
            }
        }
        None
    }

    /// Formats a hardened `Set-Cookie` header value for a session cookie.
    #[must_use]
    pub fn build_session_cookie_header(cookie_val: &str, secure: bool) -> String {
        let secure_attr = if secure { "; Secure" } else { "" };
        format!(
            "{SESSION_COOKIE_NAME}={cookie_val}; HttpOnly; SameSite=Strict; Path=/; Max-Age={SESSION_TTL_SECS}{secure_attr}"
        )
    }

    /// Formats a `Set-Cookie` header value that clears the session cookie in the browser.
    #[must_use]
    pub fn build_clear_session_cookie_header(secure: bool) -> String {
        let secure_attr = if secure { "; Secure" } else { "" };
        format!("{SESSION_COOKIE_NAME}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{secure_attr}")
    }

    #[must_use]
    pub fn is_bearer_authenticated(&self, headers: &HeaderMap) -> bool {
        headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|auth_header| auth_header.strip_prefix("Bearer "))
            .is_some_and(|bearer| self.verify_secret(bearer.trim()))
    }

    #[must_use]
    pub fn is_authenticated(&self, headers: &HeaderMap) -> bool {
        if self.is_bearer_authenticated(headers) {
            return true;
        }
        for val in extract_session_cookies(headers) {
            if self.verify_session_cookie_value(val) {
                return true;
            }
        }
        false
    }

    /// Guards against DNS rebinding, cross-site requests (CSRF), and cross-port local attacks
    /// by strictly validating `Host`, `Origin`, `Referer`, and `Sec-Fetch-Site`.
    #[must_use]
    pub fn validate_host_and_origin(&self, headers: &HeaderMap, is_mutating: bool) -> bool {
        let Ok(host_parsed) = parse_single_host_header(headers) else {
            return false;
        };

        if !self.allow_remote {
            let Some((host_only, _)) = host_parsed else {
                return false;
            };
            if !is_loopback_host(host_only) {
                return false;
            }
        }

        if is_mutating {
            if is_cross_site_fetch(headers) {
                return false;
            }

            let origin_count = headers.get_all(axum::http::header::ORIGIN).iter().count();
            if origin_count > 1 {
                return false;
            }
            if let Some(origin_val) = headers.get(axum::http::header::ORIGIN) {
                let Some(origin) = origin_val.to_str().ok().and_then(extract_url_origin) else {
                    return false;
                };
                if !self.is_allowed_source_origin(origin, host_parsed) {
                    return false;
                }
            } else if headers.contains_key(axum::http::header::COOKIE)
                && !self.is_bearer_authenticated(headers)
            {
                let Some(referer_val) = headers.get(axum::http::header::REFERER) else {
                    return false;
                };
                let Some(referer) = referer_val.to_str().ok().and_then(extract_url_origin) else {
                    return false;
                };
                if !self.is_allowed_source_origin(referer, host_parsed) {
                    return false;
                }
            }
        }

        let _ = self.bind_addr;
        true
    }

    /// Checks whether the `Origin` header is allowed for CORS responses (strictly same-origin;
    /// never permits wildcards or cross-origin callers).
    #[must_use]
    pub fn is_cors_origin_allowed(&self, headers: &HeaderMap) -> bool {
        let Ok(host_parsed) = parse_single_host_header(headers) else {
            return false;
        };
        if headers.get_all(axum::http::header::ORIGIN).iter().count() != 1 {
            return false;
        }
        let Some(origin) = headers
            .get(axum::http::header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            .and_then(extract_url_origin)
        else {
            return false;
        };
        self.is_allowed_source_origin(origin, host_parsed)
    }

    fn is_allowed_source_origin(
        &self,
        source: ParsedOrigin<'_>,
        host_header: Option<(&str, Option<u16>)>,
    ) -> bool {
        if !self.allow_remote {
            if !is_loopback_host(source.host) {
                return false;
            }
            if let Some((_, Some(host_port))) = host_header {
                return source.effective_port() == host_port;
            }
            return true;
        }
        if source.host.is_empty() {
            return false;
        }
        host_header.is_some_and(|(host_only, _)| source.host.eq_ignore_ascii_case(host_only))
    }

    fn constant_time_str_eq(&self, a: &str, b: &str) -> bool {
        let digest_a = self.sign(SECRET_COMPARE_DOMAIN, a.as_bytes());
        let digest_b = self.sign(SECRET_COMPARE_DOMAIN, b.as_bytes());
        bool::from(digest_a.as_slice().ct_eq(digest_b.as_slice()))
    }

    fn sign(&self, domain: &[u8], msg: &[u8]) -> [u8; 32] {
        let key = *self
            .signing_key
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Ok(mut mac) = HmacSha256::new_from_slice(&key) else {
            return [0u8; 32];
        };
        mac.update(domain);
        mac.update(msg);
        let result = mac.finalize().into_bytes();
        let mut out = [0u8; 32];
        out.copy_from_slice(&result);
        out
    }
}

/// Safely extracts the client IP for rate limiting.
///
/// Proxy forwarding headers (`X-Forwarded-For`, `X-Real-IP`) are ignored unless
/// `trust_proxy_headers` is explicitly enabled AND the direct peer is loopback.
#[must_use]
pub fn extract_client_ip(
    connect_ip: IpAddr,
    headers: &HeaderMap,
    trust_proxy_headers: bool,
) -> IpAddr {
    if !trust_proxy_headers || !connect_ip.is_loopback() {
        return connect_ip;
    }
    if let Some(xff) = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
    {
        for part in xff.rsplit(',') {
            if let Ok(ip) = part.trim().parse::<IpAddr>() {
                return ip;
            }
        }
    }
    if let Some(real_ip) = headers
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<IpAddr>().ok())
    {
        return real_ip;
    }
    connect_ip
}

fn is_rate_limit_entry_active(entry: &RateLimitEntry, now: Instant) -> bool {
    entry.locked_until.is_some_and(|until| now < until)
        || now.saturating_duration_since(entry.window_start) < LOCKOUT_DURATION
}

fn extract_session_cookies(headers: &HeaderMap) -> Vec<&str> {
    let mut out = Vec::new();
    for header_val in headers.get_all(axum::http::header::COOKIE) {
        let Ok(cookie_header) = header_val.to_str() else {
            continue;
        };
        for part in cookie_header.split(';') {
            let part = part.trim();
            if let Some(rest) = part.strip_prefix(SESSION_COOKIE_NAME)
                && let Some(val) = rest.strip_prefix('=')
            {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed);
                }
            }
        }
    }
    out
}

fn is_cross_site_fetch(headers: &HeaderMap) -> bool {
    headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|val| val.trim().eq_ignore_ascii_case("cross-site"))
}

#[derive(Clone, Copy)]
struct ParsedOrigin<'a> {
    host: &'a str,
    port: Option<u16>,
    default_port: u16,
}

impl ParsedOrigin<'_> {
    fn effective_port(self) -> u16 {
        self.port.unwrap_or(self.default_port)
    }
}

fn parse_single_host_header(headers: &HeaderMap) -> Result<Option<(&str, Option<u16>)>, ()> {
    let mut iter = headers.get_all(axum::http::header::HOST).iter();
    let Some(first) = iter.next() else {
        return Ok(None);
    };
    if iter.next().is_some() {
        return Err(());
    }
    let raw = first.to_str().map_err(|_| ())?;
    parse_host_and_port(raw).map(Some).ok_or(())
}

fn extract_url_origin(url: &str) -> Option<ParsedOrigin<'_>> {
    let (after_scheme, default_port) = if let Some(rest) = url.strip_prefix("http://") {
        (rest, 80u16)
    } else {
        let rest = url.strip_prefix("https://")?;
        (rest, 443u16)
    };
    let authority = after_scheme.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let (host, port) = parse_host_and_port(authority)?;
    Some(ParsedOrigin {
        host,
        port,
        default_port,
    })
}

fn parse_host_and_port(authority: &str) -> Option<(&str, Option<u16>)> {
    let authority = authority.trim();
    if authority.is_empty()
        || authority
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '@' | '/' | '?' | '#' | '\\'))
    {
        return None;
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let (ipv6, after_bracket) = rest.split_once(']')?;
        if ipv6.is_empty() {
            return None;
        }
        if after_bracket.is_empty() {
            return Some((ipv6, None));
        }
        let port_str = after_bracket.strip_prefix(':')?;
        let port = port_str.parse::<u16>().ok()?;
        return Some((ipv6, Some(port)));
    }
    if let Some((host, port_str)) = authority.split_once(':') {
        if host.is_empty() || port_str.contains(':') {
            return None;
        }
        let port = port_str.parse::<u16>().ok()?;
        return Some((host, Some(port)));
    }
    Some((authority, None))
}

fn is_loopback_host(host: &str) -> bool {
    host == "127.0.0.1" || host == "::1" || host.eq_ignore_ascii_case("localhost")
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn fill_csprng_bytes(dest: &mut [u8]) {
    let mut rng = rand::rng();
    rng.fill_bytes(dest);
}

/// Generates a cryptographically random 40-character alphanumeric access token using CSPRNG
/// rejection sampling (no modulo bias).
#[must_use]
pub fn generate_access_token() -> String {
    let mut token = String::with_capacity(ACCESS_TOKEN_LEN);
    let mut buf = [0u8; 64];
    let limit = (256usize / ACCESS_TOKEN_CHARSET.len()) * ACCESS_TOKEN_CHARSET.len();
    while token.len() < ACCESS_TOKEN_LEN {
        fill_csprng_bytes(&mut buf);
        for &byte in &buf {
            if usize::from(byte) < limit {
                let idx = usize::from(byte) % ACCESS_TOKEN_CHARSET.len();
                token.push(char::from(ACCESS_TOKEN_CHARSET[idx]));
                if token.len() == ACCESS_TOKEN_LEN {
                    break;
                }
            }
        }
    }
    token
}

/// Computes PBKDF2-HMAC-SHA256 (RFC 2898) using only `hmac` + `sha2`.
fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let Ok(base_mac) = HmacSha256::new_from_slice(password) else {
        return [0u8; 32];
    };
    let mut mac = base_mac.clone();
    mac.update(salt);
    mac.update(&1u32.to_be_bytes());
    let mut u = [0u8; 32];
    u.copy_from_slice(&mac.finalize().into_bytes());
    let mut out = u;
    for _ in 1..iterations {
        let mut inner = base_mac.clone();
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
    let mut salt = [0u8; MIN_SALT_BYTES];
    fill_csprng_bytes(&mut salt);
    let derived = pbkdf2_hmac_sha256(password.as_bytes(), &salt, PBKDF2_ITERATIONS);
    format!(
        "pbkdf2_sha256${PBKDF2_ITERATIONS}${}${}",
        hex::encode(salt),
        hex::encode(derived)
    )
}

/// Verifies a password against an encoded `pbkdf2_sha256$<iters>$<salt_hex>$<hash_hex>` string
/// in constant time while enforcing minimum iteration count and salt length.
#[must_use]
pub fn verify_pbkdf2_password(password: &str, encoded: &str) -> bool {
    if password.is_empty() || password.len() > MAX_PASSWORD_BYTES {
        return false;
    }
    let mut parts = encoded.split('$');
    let Some("pbkdf2_sha256") = parts.next() else {
        return false;
    };
    let Ok(iters) = parts.next().unwrap_or_default().parse::<u32>() else {
        return false;
    };
    if !(MIN_PBKDF2_ITERATIONS..=MAX_PBKDF2_ITERATIONS).contains(&iters) {
        return false;
    }
    let Ok(salt) = hex::decode(parts.next().unwrap_or_default()) else {
        return false;
    };
    if salt.len() < MIN_SALT_BYTES {
        return false;
    }
    let Ok(expected) = hex::decode(parts.next().unwrap_or_default()) else {
        return false;
    };
    if parts.next().is_some() || expected.len() != 32 {
        return false;
    }
    let actual = pbkdf2_hmac_sha256(password.as_bytes(), &salt, iters);
    bool::from(actual.as_slice().ct_eq(expected.as_slice()))
}

/// Returns `true` when an existing `pbkdf2_sha256` hash uses fewer iterations than the current target.
#[must_use]
pub fn password_needs_rehash(encoded: &str) -> bool {
    let mut parts = encoded.split('$');
    let Some("pbkdf2_sha256") = parts.next() else {
        return false;
    };
    parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .is_some_and(|iters| (MIN_PBKDF2_ITERATIONS..PBKDF2_ITERATIONS).contains(&iters))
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
        assert!(!password_needs_rehash(&encoded));

        // Backward compatibility with legacy 100,000-iteration hashes
        let salt = [0x42u8; 16];
        let derived = pbkdf2_hmac_sha256(b"legacy-pass", &salt, 100_000);
        let legacy = format!(
            "pbkdf2_sha256$100000${}${}",
            hex::encode(salt),
            hex::encode(derived)
        );
        assert!(verify_pbkdf2_password("legacy-pass", &legacy));
        assert!(password_needs_rehash(&legacy));

        // Reject weak iterations and short salts
        let weak_iters = format!(
            "pbkdf2_sha256$1${}${}",
            hex::encode(salt),
            hex::encode(pbkdf2_hmac_sha256(b"weak", &salt, 1))
        );
        assert!(!verify_pbkdf2_password("weak", &weak_iters));

        let short_salt = [0x11u8; 4];
        let short_salt_hash = format!(
            "pbkdf2_sha256$100000${}${}",
            hex::encode(short_salt),
            hex::encode(pbkdf2_hmac_sha256(b"short", &short_salt, 100_000))
        );
        assert!(!verify_pbkdf2_password("short", &short_salt_hash));
    }

    #[test]
    fn session_tokens_are_unique_expire_revoke_and_rotate() {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25590);
        let auth = AuthManager::new("tok12345".into(), String::new(), addr, false);

        let c1 = auth.create_session_cookie_value();
        let c2 = auth.create_session_cookie_value();
        assert_ne!(c1, c2, "sessions issued in the same second must have unique CSPRNG IDs");
        assert!(auth.verify_session_cookie_value(&c1));
        assert!(auth.verify_session_cookie_value(&c2));
        assert!(!auth.verify_session_cookie_value("0.deadbeef"));

        // Expiration check
        let expired = auth.create_session_cookie_value_at(1_000, 60);
        assert!(auth.parse_and_verify_session(&expired, 1_059).is_some());
        assert!(auth.parse_and_verify_session(&expired, 1_060).is_none());
        assert!(auth.parse_and_verify_session(&expired, 1_061).is_none());

        // Single-session revocation (logout)
        assert!(auth.revoke_session_cookie_value(&c1));
        assert!(!auth.verify_session_cookie_value(&c1));
        assert!(auth.verify_session_cookie_value(&c2));
        assert!(!auth.revoke_session_cookie_value(&c1));

        // Session rotation revokes old and issues valid new
        let c3 = auth.rotate_session_cookie_value(&c2).unwrap();
        assert!(!auth.verify_session_cookie_value(&c2));
        assert!(auth.verify_session_cookie_value(&c3));

        // Header-based logout revokes session cookie
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::COOKIE,
            HeaderValue::from_str(&format!("{SESSION_COOKIE_NAME}={c3}")).unwrap(),
        );
        assert!(auth.is_authenticated(&headers));
        assert!(auth.revoke_session_from_headers(&headers));
        assert!(!auth.is_authenticated(&headers));
    }

    #[test]
    fn token_and_password_rotation_invalidates_existing_sessions() {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25590);
        let auth = AuthManager::new("initial-token".into(), String::new(), addr, false);
        let session = auth.create_session_cookie_value();
        assert!(auth.verify_session_cookie_value(&session));

        let new_token = auth.rotate_access_token();
        assert_eq!(new_token.len(), ACCESS_TOKEN_LEN);
        assert!(new_token.bytes().all(|b| b.is_ascii_alphanumeric()));
        assert!(!auth.verify_secret("initial-token"));
        assert!(auth.verify_secret(&new_token));
        assert!(!auth.verify_session_cookie_value(&session));

        let session2 = auth.create_session_cookie_value();
        assert!(auth.verify_session_cookie_value(&session2));
        auth.update_password_hash(hash_pbkdf2_password("new-strong-password"));
        assert!(!auth.verify_session_cookie_value(&session2));
        assert!(auth.verify_secret("new-strong-password"));
    }

    #[test]
    fn session_cookie_and_host_origin_checks() {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25590);
        let auth = AuthManager::new("tok12345".into(), String::new(), addr, false);
        assert!(auth.verify_secret("tok12345"));
        assert!(!auth.verify_secret("bad"));
        assert!(!auth.verify_secret("tok123456"));

        let cookie = auth.create_session_cookie_value();
        assert!(auth.verify_session_cookie_value(&cookie));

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
        assert!(auth.is_cors_origin_allowed(&headers));

        // Cross-port local origin must be rejected in local mode
        headers.insert(
            axum::http::header::ORIGIN,
            HeaderValue::from_static("http://127.0.0.1:3000"),
        );
        assert!(!auth.validate_host_and_origin(&headers, true));
        assert!(!auth.is_cors_origin_allowed(&headers));

        // Origin: null and evil origins must be rejected
        headers.insert(axum::http::header::ORIGIN, HeaderValue::from_static("null"));
        assert!(!auth.validate_host_and_origin(&headers, true));
        assert!(!auth.is_cors_origin_allowed(&headers));

        headers.insert(
            axum::http::header::ORIGIN,
            HeaderValue::from_static("https://evil.example"),
        );
        assert!(!auth.validate_host_and_origin(&headers, true));
        assert!(!auth.is_cors_origin_allowed(&headers));

        // Malformed bracketed IPv6 host injection must be rejected
        headers.insert(
            axum::http::header::HOST,
            HeaderValue::from_static("[::1]evil.com"),
        );
        headers.insert(
            axum::http::header::ORIGIN,
            HeaderValue::from_static("http://[::1]evil.com"),
        );
        assert!(!auth.validate_host_and_origin(&headers, false));
        assert!(!auth.validate_host_and_origin(&headers, true));
    }

    #[test]
    fn csrf_blocks_cross_site_fetch_and_invalid_bearer_bypass() {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25590);
        let auth = AuthManager::new("valid-tok".into(), String::new(), addr, false);
        let session = auth.create_session_cookie_value();

        // Bogus Authorization header must NOT bypass missing Origin/Referer for cookie auth
        let mut bypass_headers = HeaderMap::new();
        bypass_headers.insert(
            axum::http::header::HOST,
            HeaderValue::from_static("127.0.0.1:25590"),
        );
        bypass_headers.insert(
            axum::http::header::COOKIE,
            HeaderValue::from_str(&format!("{SESSION_COOKIE_NAME}={session}")).unwrap(),
        );
        bypass_headers.insert(
            axum::http::header::AUTHORIZATION,
            HeaderValue::from_static("Bearer fake-token"),
        );
        assert!(!auth.validate_host_and_origin(&bypass_headers, true));

        // Sec-Fetch-Site: cross-site must be rejected on mutating requests
        let mut cross_site = HeaderMap::new();
        cross_site.insert(
            axum::http::header::HOST,
            HeaderValue::from_static("127.0.0.1:25590"),
        );
        cross_site.insert(
            axum::http::header::ORIGIN,
            HeaderValue::from_static("http://127.0.0.1:25590"),
        );
        cross_site.insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
        assert!(!auth.validate_host_and_origin(&cross_site, true));

        cross_site.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
        assert!(auth.validate_host_and_origin(&cross_site, true));
    }

    #[test]
    fn rate_limit_blocks_after_max_failures_and_respects_ip_extraction() {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25590);
        let auth = AuthManager::new("tok".into(), String::new(), addr, false);
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        for _ in 0..MAX_FAILED_ATTEMPTS {
            assert!(!auth.is_rate_limited(ip));
            auth.record_failure(ip);
        }
        assert!(auth.is_rate_limited(ip));
        assert!(auth.rate_limit_remaining(ip).is_some());
        auth.clear_failures(ip);
        assert!(!auth.is_rate_limited(ip));

        // Proxy IP spoofing check
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("203.0.113.9, 198.51.100.7"),
        );
        let remote_peer = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 50));
        assert_eq!(extract_client_ip(remote_peer, &headers, false), remote_peer);
        assert_eq!(extract_client_ip(remote_peer, &headers, true), remote_peer);
        assert_eq!(extract_client_ip(ip, &headers, false), ip);
        assert_eq!(
            extract_client_ip(ip, &headers, true),
            IpAddr::V4(Ipv4Addr::new(198, 51, 100, 7))
        );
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
            if let Some(old_time) =
                Instant::now().checked_sub(LOCKOUT_DURATION + Duration::from_secs(5))
            {
                map.insert(
                    expired_ip,
                    RateLimitEntry {
                        failures: MAX_FAILED_ATTEMPTS,
                        window_start: old_time,
                        locked_until: Some(old_time),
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
            HeaderValue::from_static("pumpkin_panel_session=abc.def.123"),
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
            HeaderValue::from_static("pumpkin_panel_session=abc.def.123"),
        );
        assert!(!remote_auth.validate_host_and_origin(&remote_headers, true));

        remote_headers.insert(
            axum::http::header::REFERER,
            HeaderValue::from_static("https://panel.example.com:25590/settings"),
        );
        assert!(remote_auth.validate_host_and_origin(&remote_headers, true));
    }
}
