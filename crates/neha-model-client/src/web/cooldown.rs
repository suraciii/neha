//! Bounded process-local cool down for transient standalone-search failures.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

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

fn cache() -> &'static Mutex<HashMap<Key, State>> {
    static CACHE: OnceLock<Mutex<HashMap<Key, State>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn key(backend: SearchBackend, base_url: &str) -> Key {
    let base = match backend {
        SearchBackend::DeepSeek => {
            deepseek::deepseek_tools_url(base_url, deepseek::DeepSeekTool::Search)
                .unwrap_or_else(|_| base_url.trim().to_owned())
        }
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

/// Returns whether this backend/base recently failed transiently.
///
/// The key is the backend plus its normalized endpoint, so fixed vendors share
/// one cool down and DeepSeek's equivalent `/v1` spellings do not fork it.
#[must_use]
pub fn is_cooling_down(backend: SearchBackend, base_url: &str) -> bool {
    let key = key(backend, base_url);
    let mut cache = cache().lock().unwrap_or_else(|error| error.into_inner());
    is_cooling_down_at(&mut cache, &key, Instant::now())
}

/// Records one transient failure, doubling the delay up to five minutes.
///
/// Non-transient errors are ignored. The cache is bounded to 256 live entries.
pub fn record_failure(backend: SearchBackend, base_url: &str, error: &WebError) {
    if !error.is_cooldown_worthy() {
        return;
    }
    let key = key(backend, base_url);
    let mut cache = cache().lock().unwrap_or_else(|error| error.into_inner());
    record_failure_at(&mut cache, key, Instant::now());
}

/// Clears cool down after a successful search or an explicit recovery.
pub fn clear(backend: SearchBackend, base_url: &str) {
    let key = key(backend, base_url);
    cache()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .remove(&key);
}

fn is_cooling_down_at(cache: &mut HashMap<Key, State>, key: &Key, now: Instant) -> bool {
    if cache.get(key).is_some_and(|state| state.expires_at > now) {
        return true;
    }
    cache.remove(key);
    false
}

fn record_failure_at(cache: &mut HashMap<Key, State>, key: Key, now: Instant) {
    cache.retain(|_, state| state.expires_at > now);
    let consecutive_failures = cache
        .get(&key)
        .map_or(0, |state| state.consecutive_failures)
        .saturating_add(1);
    let multiplier = 2_u32.pow((consecutive_failures - 1).min(MAX_FAILURES_BEFORE_CAP));
    let delay = INITIAL_COOLDOWN
        .saturating_mul(multiplier)
        .min(MAX_COOLDOWN);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(status: u16) -> WebError {
        WebError::Http {
            status,
            detail: "failure".to_owned(),
        }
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
        record_failure_at(&mut cache, key.clone(), start);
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
            record_failure_at(&mut cache, key.clone(), start + Duration::from_secs(second));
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

        record_failure_at(&mut cache, key.clone(), start + Duration::from_secs(400));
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
