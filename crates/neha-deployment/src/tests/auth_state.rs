//! Process-local and PostgreSQL authentication state tests for the Deployment
//! runtime database.

use neha_net::auth_state::local;

fn unique_suffix() -> String {
    let id = neha::id::Id::new().to_string();
    let hex: String = id.chars().filter(char::is_ascii_hexdigit).collect();
    hex[hex.len() - 12..].to_owned()
}

#[tokio::test]
async fn rate_limits_slide_across_aligned_window_boundaries() {
    let backends = vec![local()];
    #[cfg(feature = "postgres")]
    let backends = backends.into_iter().chain(postgres_tests::backends().await);
    let kind = format!("sliding-{}", unique_suffix());
    let key = format!("same-key-{}", unique_suffix());
    let boundary = 1_800_000_000_000_000_i64;
    let times = [
        boundary - 1_000,
        boundary - 1_000,
        boundary - 1_000,
        boundary - 1_000,
        boundary + 1_000,
        boundary + 1_000,
    ];
    for backend in backends {
        for (index, at) in times.into_iter().enumerate() {
            let allowed = backend
                .reserve_rate(&kind, &key, 900, 5, 10, at)
                .await
                .unwrap()
                .allowed;
            assert_eq!(allowed, index < 5, "attempt {index} at {at}");
        }
    }
}

#[cfg(feature = "postgres")]
mod postgres_tests;
