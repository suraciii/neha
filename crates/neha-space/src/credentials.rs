//! The request credential rule shared by the Control Plane and Space HTTP
//! surfaces.

use axum::http::HeaderMap;
use axum::http::header::AUTHORIZATION;

/// Selects the bearer credential a request explicitly carries.
///
/// Header presence is authoritative: a malformed or unsupported Authorization
/// header never falls back to a cookie. The scheme is case-insensitive.
pub(crate) fn request_credential(headers: &HeaderMap) -> Result<Option<&str>, ()> {
    if !headers.contains_key(AUTHORIZATION) {
        return Ok(None);
    }
    let value = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .ok_or(())?;
    let (scheme, token) = value.split_once(' ').ok_or(())?;
    let token = token.trim();
    if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() {
        return Err(());
    }
    Ok(Some(token))
}
