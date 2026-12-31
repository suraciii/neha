//! The single `Origin` header rule shared by HTTP surfaces.

use http::HeaderMap;
use http::header::ORIGIN;

/// A request carried an unreadable or repeated `Origin` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidOrigin;

/// Reads the one `Origin` header a request carries, if any.
///
/// A malformed (non-UTF-8) or repeated `Origin` is never treated as absent:
/// failing closed keeps a proxy from smuggling an unreadable or second value
/// past the check.
pub fn single_origin(headers: &HeaderMap) -> Result<Option<&str>, InvalidOrigin> {
    let mut origins = headers.get_all(ORIGIN).iter();
    let Some(first) = origins.next() else {
        return Ok(None);
    };
    let origin = first.to_str().map_err(|_| InvalidOrigin)?;
    if origins.next().is_some() {
        return Err(InvalidOrigin);
    }
    Ok(Some(origin))
}

#[cfg(test)]
mod tests {
    use http::{HeaderMap, HeaderValue, header::ORIGIN};

    use super::{InvalidOrigin, single_origin};

    #[test]
    fn absent_and_single_origin_headers_return_expected_values() {
        let absent = HeaderMap::new();
        assert_eq!(single_origin(&absent), Ok(None));

        let mut single = HeaderMap::new();
        single.insert(
            ORIGIN,
            HeaderValue::from_static("https://space.example.com"),
        );
        assert_eq!(
            single_origin(&single),
            Ok(Some("https://space.example.com"))
        );
    }

    #[test]
    fn malformed_or_repeated_origin_headers_fail_closed() {
        let mut non_utf8 = HeaderMap::new();
        non_utf8.append(
            ORIGIN,
            HeaderValue::from_bytes(b"\xff\xfe").expect("opaque bytes"),
        );
        assert_eq!(single_origin(&non_utf8), Err(InvalidOrigin));

        let mut repeated = HeaderMap::new();
        repeated.append(
            ORIGIN,
            HeaderValue::from_static("https://space.example.com"),
        );
        repeated.append(ORIGIN, HeaderValue::from_static("https://evil.example"));
        assert_eq!(single_origin(&repeated), Err(InvalidOrigin));

        let mut duplicate_same = HeaderMap::new();
        duplicate_same.append(
            ORIGIN,
            HeaderValue::from_static("https://space.example.com"),
        );
        duplicate_same.append(
            ORIGIN,
            HeaderValue::from_static("https://space.example.com"),
        );
        assert_eq!(single_origin(&duplicate_same), Err(InvalidOrigin));
    }
}
