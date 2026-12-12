//! Request filtering and response hardening.
//!
//! The server runs commands, so every request passes three gates:
//!
//! 1. [`check_host_origin`]: the `Host` header must name this server on the
//!    loopback interface (defeats DNS rebinding) and an `Origin` header, if
//!    present, must be this server's own origin (defeats cross-site
//!    requests). API requests marked cross-site by `Sec-Fetch-Site` are
//!    refused as well.
//! 2. [`require_token`] (API routes only): `Authorization: Bearer <token>`
//!    with the per-process token, compared in constant time.
//! 3. [`security_headers`]: CSP and friends on every response, and
//!    `Cache-Control: no-store` on API responses. No CORS headers are ever
//!    sent.

use crate::AppState;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::sync::Arc;

pub(crate) const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; \
     connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// A fresh token: 256 bits from the operating system's RNG, hex encoded.
pub fn generate_token() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| std::io::Error::other(format!("no secure random source: {e}")))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Equality whose running time does not depend on where the inputs differ.
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let diff = a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y));
    std::hint::black_box(diff) == 0
}

fn forbidden(message: &'static str) -> Response {
    (StatusCode::FORBIDDEN, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], message).into_response()
}

fn header_str(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

pub(crate) async fn check_host_origin(State(state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    let Some(host) = header_str(headers, header::HOST).filter(|h| state.allowed_hosts.iter().any(|a| a == h)) else {
        return forbidden("forbidden: unexpected Host header\n");
    };
    if let Some(authority) = req.uri().authority()
        && authority.as_str() != host
    {
        return forbidden("forbidden: unexpected request target\n");
    }
    if headers.get_all(header::ORIGIN).iter().count() > 1 {
        return forbidden("forbidden: cross-origin request\n");
    }
    if let Some(origin) = headers.get(header::ORIGIN) {
        let own = format!("http://{host}");
        if origin.as_bytes() != own.as_bytes() {
            return forbidden("forbidden: cross-origin request\n");
        }
    }
    if req.uri().path().starts_with("/api/")
        && let Some(site) = headers.get("sec-fetch-site")
        && !(site == "same-origin" || site == "none")
    {
        return forbidden("forbidden: cross-site request\n");
    }
    next.run(req).await
}

pub(crate) async fn require_token(State(state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let presented = header_str(req.headers(), header::AUTHORIZATION).and_then(|v| v.strip_prefix("Bearer "));
    let ok = presented.is_some_and(|t| constant_time_eq(t.trim().as_bytes(), state.token.as_bytes()));
    if !ok {
        let mut resp = crate::api::error(StatusCode::UNAUTHORIZED, "missing or invalid access token");
        resp.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        return resp;
    }
    state.authenticated.send_if_modified(|used| !std::mem::replace(used, true));
    next.run(req).await
}

pub(crate) async fn security_headers(req: Request, next: Next) -> Response {
    let api = req.uri().path().starts_with("/api/");
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert("cross-origin-opener-policy", HeaderValue::from_static("same-origin"));
    h.insert("cross-origin-resource-policy", HeaderValue::from_static("same-origin"));
    if api {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    } else {
        h.entry(header::CACHE_CONTROL).or_insert(HeaderValue::from_static("no-cache"));
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_random_and_long() {
        let a = generate_token().unwrap();
        let b = generate_token().unwrap();
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn constant_time_comparison() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
        assert!(!constant_time_eq(b"", b"a"));
    }
}
