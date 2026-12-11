//! The request credential rule shared by the Control Plane and Space HTTP
//! surfaces.

use axum::http::HeaderMap;
use axum::http::header::AUTHORIZATION;

/// A request carried an `Authorization` header that is not a valid bearer token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[doc(hidden)]
pub struct InvalidAuthorization;

/// Selects the bearer credential a request explicitly carries.
///
/// Header presence is authoritative: a malformed or unsupported Authorization
/// header never falls back to a cookie. The scheme is case-insensitive.
#[doc(hidden)]
pub fn request_credential(headers: &HeaderMap) -> Result<Option<&str>, InvalidAuthorization> {
    if !headers.contains_key(AUTHORIZATION) {
        return Ok(None);
    }
    let value = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .ok_or(InvalidAuthorization)?;
    let (scheme, token) = value.split_once(' ').ok_or(InvalidAuthorization)?;
    let token = token.trim();
    if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() {
        return Err(InvalidAuthorization);
    }
    Ok(Some(token))
}
