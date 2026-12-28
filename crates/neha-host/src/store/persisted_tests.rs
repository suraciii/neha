//! Append-only examples of stored Host rows. Keep the old encodings literal:
//! writing through today's serializers would hide a loss of compatibility.

use super::{HostError, HostStore, schema};
use neha::id::Id;
use neha::surface::{ThinkingApi, ThinkingLevel};

#[tokio::test]
async fn golden_persisted_rows_still_decode_through_the_host_store() -> Result<(), HostError> {
    let directory = tempfile::tempdir()?;
    let pool = schema::open_sqlite(directory.path()).await?;
    sqlx::raw_sql(
        r#"
        INSERT INTO host_models (id, provider_id, name, context_limit, max_output, reads_images,
            tools, thinking_json, pricing_json, published, created_at, updated_at)
        VALUES ('0196f5b0-0000-7000-8000-000000000003', '0196f5b0-0000-7000-8000-000000000002',
            'golden-model', 128000, 8192, 0, 1,
            '{"levels":[{"level":"off","api":null},{"level":"high","api":8192}]}',
            '{"input":3000000,"output":15000000}', 1, 100, 100);
        INSERT INTO host_account_credits (account_id, granted_micro_usd, spent_micro_usd, updated_at)
        VALUES ('0196f5b0-0000-7000-8000-000000000001', 5000000, 1250000, 100);
        INSERT INTO host_account_credit_grants (id, account_id, kind, amount_micro_usd, created_at)
        VALUES ('0196f5b0-0000-7000-8000-000000000004', '0196f5b0-0000-7000-8000-000000000001',
            'grant', 5000000, 100);
        INSERT INTO host_account_identities (id, account_id, provider_id, subject, created_at)
        VALUES ('0196f5b0-0000-7000-8000-000000000005', '0196f5b0-0000-7000-8000-000000000001',
            'github', 'golden-subject', 100);
        INSERT INTO push_relay_channels (id, account_id, stream_token_hash, created_at, last_seen)
        VALUES ('golden-channel-0001', '0196f5b0-0000-7000-8000-000000000001',
            X'fd58dbd0e90c57bb113b84c53f538e03683e166420a3e9c7c5e28b5a3f74d625', 100, 100);
        INSERT INTO push_relay_messages (id, channel_id, payload, encoding, ttl, created_at, expires_at)
        VALUES ('golden-message-0001', 'golden-channel-0001', X'0100ff', 'aes128gcm', 60, 100, 60000000100);
        "#,
    )
    .execute(&pool)
    .await?;
    pool.close().await;

    let store = HostStore::open(directory.path()).await?;
    let account: Id = "0196f5b0-0000-7000-8000-000000000001".parse().unwrap();
    let model = store
        .host_model("0196f5b0-0000-7000-8000-000000000003".parse().unwrap())
        .await?
        .unwrap();
    let levels = model.thinking.unwrap().levels;
    assert_eq!(levels[0].level, ThinkingLevel::Off);
    assert_eq!(levels[1].api, Some(ThinkingApi::Tokens(8192)));
    let pricing = model.pricing.unwrap();
    assert_eq!((pricing.input, pricing.output), (3_000_000, 15_000_000));
    assert_eq!(pricing.cache_read, None);

    let credit = store.account_credit(account).await?.unwrap();
    assert_eq!(
        (credit.granted_micro_usd, credit.spent_micro_usd),
        (5_000_000, 1_250_000)
    );
    let grants = store.list_account_credit_grants(account).await?;
    assert_eq!(grants[0].amount_micro_usd, credit.granted_micro_usd);
    let identities = store.identities(account).await?;
    assert_eq!(identities[0].provider_id, "github");
    assert_eq!(identities[0].subject, "golden-subject");

    let channel = store
        .authenticate_push_relay_channel("golden-channel-0001", "golden-stream-token", 101)
        .await?
        .unwrap();
    assert_eq!(channel.account_id, account);
    let messages = store
        .push_relay_messages_for_channels(&[channel.id], 101, 1)
        .await?;
    assert_eq!(messages[0].payload, [1, 0, 255]);
    assert_eq!(messages[0].encoding, "aes128gcm");
    Ok(())
}
