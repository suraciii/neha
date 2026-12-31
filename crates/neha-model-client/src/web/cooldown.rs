//! Bounded per-client cool down for transient standalone-search failures.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::header::{HeaderMap, RETRY_AFTER};

use super::{SearchBackend, WebError, brave, deepseek, tavily};

const INITIAL_COOLDOWN: Duration = Duration::from_secs(30);
const MAX_COOLDOWN: Duration = Duration::from_secs(300);
const MAX_FAILURES_BEFORE_CAP: u32 = 4;
const CAPACITY: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    backend: SearchBackend,
    base_url: String,
}

#[derive(Debug)]
struct State {
    expires_at: Instant,
    consecutive_failures: u32,
}

/// Per-[`crate::ModelClient`] bounded cool down table for standalone search
/// failures, isolating each Space from another tenant's transient 429s or
/// outages.
#[derive(Default)]
pub(crate) struct SearchCooldownCache {
    entries: Mutex<HashMap<Key, State>>,
}

impl SearchCooldownCache {
    /// Returns whether this backend/base recently failed transiently on this
    /// client.
    pub(crate) fn is_cooling_down(&self, backend: SearchBackend, base_url: &str) -> bool {
        let key = key(backend, base_url);
        let mut cache = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        is_cooling_down_at(&mut cache, &key, Instant::now())
    }

    /// Records one transient failure, honoring `Retry-After` or doubling the
    /// fallback delay up to five minutes. Non-transient errors are ignored.
    pub(crate) fn record_failure(&self, backend: SearchBackend, base_url: &str, error: &WebError) {
        if !error.is_cooldown_worthy() {
            return;
        }
        let key = key(backend, base_url);
        let mut cache = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        record_failure_at(&mut cache, key, Instant::now(), error);
    }

    /// Clears cool down after a successful search or an explicit recovery.
    pub(crate) fn clear(&self, backend: SearchBackend, base_url: &str) {
        let key = key(backend, base_url);
        self.entries
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&key);
    }
}

fn key(backend: SearchBackend, base_url: &str) -> Key {
    let base = match backend {
        SearchBackend::DeepSeek => {
            deepseek::deepseek_tools_url(base_url, deepseek::DeepSeekTool::Search)
                .unwrap_or_else(|_| base_url.trim().to_owned())
        }
        SearchBackend::DeepSeekNativeAux => base_url.trim().to_owned(),
        SearchBackend::Tavily => tavily::SEARCH_URL.to_owned(),
        SearchBackend::Brave => brave::SEARCH_URL.to_owned(),
        SearchBackend::Searxng => base_url.trim().to_owned(),
    };
    let normalized = reqwest::Url::parse(&base)
        .map(|mut url| {
            url.set_query(None);
            url.set_fragment(None);
            url.to_string().trim_end_matches('/').to_owned()
        })
        .unwrap_or_else(|_| base.trim_end_matches('/').to_owned());
    Key {
        backend,
        base_url: normalized,
    }
}

fn is_cooling_down_at(cache: &mut HashMap<Key, State>, key: &Key, now: Instant) -> bool {
    if cache.get(key).is_some_and(|state| state.expires_at > now) {
        return true;
    }
    cache.remove(key);
    false
}

fn record_failure_at(cache: &mut HashMap<Key, State>, key: Key, now: Instant, error: &WebError) {
    cache.retain(|_, state| state.expires_at > now);
    let consecutive_failures = cache
        .get(&key)
        .map_or(0, |state| state.consecutive_failures)
        .saturating_add(1);
    let retry_after = match error {
        WebError::Http { retry_after, .. } => *retry_after,
        _ => None,
    };
    let delay = retry_after.unwrap_or_else(|| {
        let multiplier = 2_u32.pow((consecutive_failures - 1).min(MAX_FAILURES_BEFORE_CAP));
        INITIAL_COOLDOWN.saturating_mul(multiplier)
    });
    let delay = delay.min(MAX_COOLDOWN);
    if cache.len() >= CAPACITY
        && !cache.contains_key(&key)
        && let Some(oldest) = cache
            .iter()
            .min_by_key(|(_, state)| state.expires_at)
            .map(|(key, _)| key.clone())
    {
        cache.remove(&oldest);
    }
    cache.insert(
        key,
        State {
            expires_at: now + delay,
            consecutive_failures,
        },
    );
}

/// Reads and caps a search response's `Retry-After` header.
pub(super) fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    headers
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| parse_retry_after(value, SystemTime::now()))
}

fn parse_retry_after(value: &str, now: SystemTime) -> Option<Duration> {
    let value = value.trim();
    let delay = if let Ok(seconds) = value.parse::<u64>() {
        Duration::from_secs(seconds)
    } else {
        parse_http_date(value, now)?
            .duration_since(now)
            .unwrap_or(Duration::ZERO)
    };
    Some(delay.min(MAX_COOLDOWN))
}

/// Parses the three HTTP-date forms without adding a date dependency.
fn parse_http_date(value: &str, now: SystemTime) -> Option<SystemTime> {
    let (year, month, day, time) = if let Some((weekday, rest)) = value.split_once(',') {
        if !matches!(
            weekday,
            "Mon"
                | "Tue"
                | "Wed"
                | "Thu"
                | "Fri"
                | "Sat"
                | "Sun"
                | "Monday"
                | "Tuesday"
                | "Wednesday"
                | "Thursday"
                | "Friday"
                | "Saturday"
                | "Sunday"
        ) {
            return None;
        }
        let mut fields = rest.split_whitespace();
        if rest.contains('-') {
            let mut date = fields.next()?.split('-');
            let day = date.next()?.parse::<u32>().ok()?;
            let month = month_number(date.next()?)?;
            let year = two_digit_year(date.next()?.parse::<u32>().ok()?, now)?;
            let time = fields.next()?;
            if date.next().is_some() || fields.next()? != "GMT" || fields.next().is_some() {
                return None;
            }
            (year, month, day, time)
        } else {
            let day = fields.next()?.parse::<u32>().ok()?;
            let month = month_number(fields.next()?)?;
            let year = fields.next()?.parse::<u32>().ok()?;
            let time = fields.next()?;
            if fields.next()? != "GMT" || fields.next().is_some() {
                return None;
            }
            (year, month, day, time)
        }
    } else {
        let mut fields = value.split_whitespace();
        if !matches!(
            fields.next()?,
            "Mon" | "Tue" | "Wed" | "Thu" | "Fri" | "Sat" | "Sun"
        ) {
            return None;
        }
        let month = month_number(fields.next()?)?;
        let day = fields.next()?.parse::<u32>().ok()?;
        let time = fields.next()?;
        let year = fields.next()?.parse::<u32>().ok()?;
        if fields.next().is_some() {
            return None;
        }
        (year, month, day, time)
    };
    if year == 0 || !valid_date(year, month, day) {
        return None;
    }
    let mut clock = time.split(':');
    let hour = clock.next()?.parse::<u32>().ok()?;
    let minute = clock.next()?.parse::<u32>().ok()?;
    let second = clock.next()?.parse::<u32>().ok()?;
    if clock.next().is_some() || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let days = days_from_civil(i64::from(year), i64::from(month), i64::from(day));
    let seconds = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour * 3_600 + minute * 60 + second))?;
    if seconds >= 0 {
        UNIX_EPOCH.checked_add(Duration::from_secs(u64::try_from(seconds).ok()?))
    } else {
        UNIX_EPOCH.checked_sub(Duration::from_secs(
            u64::try_from(seconds.checked_neg()?).ok()?,
        ))
    }
}

fn month_number(month: &str) -> Option<u32> {
    [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|known| *known == month)
    .and_then(|index| u32::try_from(index).ok())
    .map(|index| index + 1)
}

fn two_digit_year(year: u32, now: SystemTime) -> Option<u32> {
    if year > 99 {
        return None;
    }
    let elapsed = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let current = 1_970_i64 + i64::try_from(elapsed / 31_557_600).ok()?;
    let mut expanded = (current / 100) * 100 + i64::from(year);
    if expanded > current + 50 {
        expanded -= 100;
    } else if expanded < current - 50 {
        expanded += 100;
    }
    u32::try_from(expanded).ok()
}

fn valid_date(year: u32, month: u32, day: u32) -> bool {
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&day)
}

/// Days since 1970-01-01 in the proleptic Gregorian calendar.
fn days_from_civil(mut year: i64, month: i64, day: i64) -> i64 {
    year -= i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let adjusted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use reqwest::header::HeaderValue;

    use super::*;

    fn failure(status: u16) -> WebError {
        WebError::Http {
            status,
            detail: "failure".to_owned(),
            retry_after: None,
        }
    }

    #[test]
    fn retry_after_accepts_delta_seconds_and_caps_the_delay() {
        let now = UNIX_EPOCH;
        let mut headers = HeaderMap::new();
        assert_eq!(retry_after(&headers), None);
        headers.insert(RETRY_AFTER, HeaderValue::from_static("45"));
        assert_eq!(retry_after(&headers), Some(Duration::from_secs(45)));
        assert_eq!(parse_retry_after("90", now), Some(Duration::from_secs(90)));
        assert_eq!(parse_retry_after("0", now), Some(Duration::ZERO));
        assert_eq!(
            parse_retry_after("999", now),
            Some(Duration::from_secs(300))
        );
        for invalid in ["", "-1", "soon", "Sun, 32 Nov 1994 08:49:37 GMT"] {
            assert_eq!(parse_retry_after(invalid, now), None, "{invalid}");
        }
    }

    #[test]
    fn retry_after_accepts_http_dates_and_caps_future_dates() {
        let now = UNIX_EPOCH + Duration::from_secs(784_111_777);
        for date in [
            "Sun, 06 Nov 1994 08:51:37 GMT",
            "Sunday, 06-Nov-94 08:51:37 GMT",
            "Sun Nov  6 08:51:37 1994",
        ] {
            assert_eq!(
                parse_retry_after(date, now),
                Some(Duration::from_secs(120)),
                "{date}"
            );
        }
        assert_eq!(
            parse_retry_after("Sun, 06 Nov 1994 09:00:00 GMT", now),
            Some(Duration::from_secs(300))
        );
        assert_eq!(
            parse_retry_after("Sun, 06 Nov 1994 08:00:00 GMT", now),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn retry_after_replaces_exponential_backoff_only_when_present() {
        let now = Instant::now();
        let key = key(SearchBackend::Searxng, "http://127.0.0.1:8080/");
        let mut cache = HashMap::new();
        record_failure_at(
            &mut cache,
            key.clone(),
            now,
            &WebError::Http {
                status: 429,
                detail: "limited".to_owned(),
                retry_after: Some(Duration::from_secs(120)),
            },
        );
        assert!(is_cooling_down_at(
            &mut cache,
            &key,
            now + Duration::from_secs(119)
        ));
        assert!(!is_cooling_down_at(
            &mut cache,
            &key,
            now + Duration::from_secs(120)
        ));

        record_failure_at(&mut cache, key.clone(), now, &failure(500));
        assert!(is_cooling_down_at(
            &mut cache,
            &key,
            now + Duration::from_secs(29)
        ));
        assert!(!is_cooling_down_at(
            &mut cache,
            &key,
            now + INITIAL_COOLDOWN
        ));
    }

    #[test]
    fn only_rate_limits_server_errors_timeouts_and_transport_failures_cool_down() {
        for error in [
            failure(400),
            failure(401),
            failure(403),
            failure(404),
            WebError::Policy,
            WebError::Protocol,
            WebError::NoSearchResults(neha::usage::Usage::default()),
            WebError::BodyTooLarge,
            WebError::Empty,
        ] {
            assert!(!error.is_cooldown_worthy(), "{error}");
        }
        for error in [
            failure(429),
            failure(500),
            failure(503),
            failure(599),
            WebError::Timeout,
            WebError::Transport("offline".to_owned()),
        ] {
            assert!(error.is_cooldown_worthy(), "{error}");
        }
    }

    #[test]
    fn cool_down_expires_exponentially_and_resets_after_expiry() {
        let start = Instant::now();
        let mut cache = HashMap::new();
        let key = key(SearchBackend::Searxng, "http://127.0.0.1:8080/");
        record_failure_at(&mut cache, key.clone(), start, &failure(500));
        assert!(is_cooling_down_at(
            &mut cache,
            &key,
            start + Duration::from_secs(29)
        ));
        assert!(!is_cooling_down_at(
            &mut cache,
            &key,
            start + INITIAL_COOLDOWN
        ));

        // Repeated failures before expiry extend the backoff, capped at 300 s.
        let mut cache = HashMap::new();
        for second in 0..5 {
            record_failure_at(
                &mut cache,
                key.clone(),
                start + Duration::from_secs(second),
                &failure(500),
            );
        }
        assert!(is_cooling_down_at(
            &mut cache,
            &key,
            start + Duration::from_secs(303)
        ));
        assert!(!is_cooling_down_at(
            &mut cache,
            &key,
            start + Duration::from_secs(304)
        ));

        record_failure_at(
            &mut cache,
            key.clone(),
            start + Duration::from_secs(400),
            &failure(500),
        );
        assert!(is_cooling_down_at(
            &mut cache,
            &key,
            start + Duration::from_secs(401)
        ));
    }

    #[test]
    fn keys_normalize_endpoints_and_the_cache_stays_bounded() {
        assert_eq!(
            key(SearchBackend::DeepSeek, "https://api.deepseek.com/v1/"),
            key(SearchBackend::DeepSeek, "https://api.deepseek.com")
        );
        assert_eq!(
            key(
                SearchBackend::DeepSeekNativeAux,
                "https://api.deepseek.com/v1/?source=run#fragment"
            ),
            key(
                SearchBackend::DeepSeekNativeAux,
                "https://api.deepseek.com/v1/"
            )
        );
        assert_ne!(
            key(
                SearchBackend::DeepSeekNativeAux,
                "https://api.deepseek.com/v1/"
            ),
            key(SearchBackend::DeepSeek, "https://api.deepseek.com/v1/")
        );
        assert_ne!(
            key(
                SearchBackend::DeepSeekNativeAux,
                "https://api.deepseek.com/v1/"
            ),
            key(
                SearchBackend::DeepSeekNativeAux,
                "https://api.deepseek.com/"
            ),
            "auxiliary search keeps the configured Provider path"
        );
        assert_eq!(
            key(SearchBackend::Tavily, ""),
            key(SearchBackend::Tavily, "https://ignored.example")
        );
        assert_eq!(
            key(SearchBackend::Searxng, "http://127.0.0.1:8080/"),
            key(SearchBackend::Searxng, "http://127.0.0.1:8080")
        );

        let now = Instant::now();
        let mut cache = HashMap::new();
        for index in 0..CAPACITY + 10 {
            record_failure_at(
                &mut cache,
                key(
                    SearchBackend::Searxng,
                    &format!("http://127.0.0.1:{}", 8080 + index),
                ),
                now + Duration::from_millis(u64::try_from(index).unwrap()),
                &failure(500),
            );
        }
        assert_eq!(cache.len(), CAPACITY);
        assert!(!cache.contains_key(&key(SearchBackend::Searxng, "http://127.0.0.1:8080")));
        assert!(cache.contains_key(&key(
            SearchBackend::Searxng,
            &format!("http://127.0.0.1:{}", 8080 + CAPACITY + 9)
        )));
    }
}
