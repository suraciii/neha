//! Tests for the Bot error's conversion onto the command surface.

use crate::error::ApiError;
use neha::error::ErrorCode;
use neha_bot::error::BotError;

#[test]
fn every_bot_error_maps_to_the_command_code_and_sentence() {
    let cases = [
        (
            BotError::internal("/private/path sk-test"),
            ErrorCode::Internal,
            "the Space hit an internal error",
        ),
        (
            BotError::invalid_argument("bad argument"),
            ErrorCode::InvalidArgument,
            "bad argument",
        ),
        (
            BotError::not_found("no such Bot"),
            ErrorCode::NotFound,
            "no such Bot",
        ),
        (
            BotError::forbidden("not allowed"),
            ErrorCode::Forbidden,
            "not allowed",
        ),
        (
            BotError::conflict("already there"),
            ErrorCode::Conflict,
            "already there",
        ),
        (
            BotError::unavailable("try later"),
            ErrorCode::Unavailable,
            "try later",
        ),
        (
            BotError::idempotency_conflict("command reused"),
            ErrorCode::IdempotencyConflict,
            "command reused",
        ),
        (
            BotError::unsupported_version("upgrade first"),
            ErrorCode::UnsupportedVersion,
            "upgrade first",
        ),
    ];

    for (bot_error, expected_code, expected_message) in cases {
        let api_error = ApiError::from(bot_error);
        assert_eq!(api_error.code(), expected_code);
        assert_eq!(api_error.message(), expected_message);
    }

    let domain_api = ApiError::mcp_domain_not_allowed();
    let expected_message = domain_api.message().to_owned();
    let domain_refused = crate::commands::bot_ports::bot_error(domain_api);
    assert!(
        matches!(domain_refused, BotError::Forbidden(ref message) if message == &expected_message),
        "expected BotError::Forbidden({expected_message:?}), got {domain_refused:?}"
    );
}

#[test]
fn a_store_failure_keeps_the_command_surface_mapping() {
    let command = neha::id::Id::new();
    let errors: Vec<(
        neha_record_sql::store::StoreError,
        neha_record_sql::store::StoreError,
    )> = vec![
        (
            neha_record_sql::store::StoreError::IdempotencyConflict(command),
            neha_record_sql::store::StoreError::IdempotencyConflict(command),
        ),
        (
            neha_record_sql::store::StoreError::CommandActorMismatch(command),
            neha_record_sql::store::StoreError::CommandActorMismatch(command),
        ),
        (
            neha_record_sql::store::StoreError::UpgradeRequired {
                kind: "future.event".to_owned(),
            },
            neha_record_sql::store::StoreError::UpgradeRequired {
                kind: "future.event".to_owned(),
            },
        ),
        (
            neha_record_sql::store::StoreError::AlreadyOwned,
            neha_record_sql::store::StoreError::AlreadyOwned,
        ),
        (
            neha_record_sql::store::StoreError::FatalProjection("broken".to_owned()),
            neha_record_sql::store::StoreError::FatalProjection("broken".to_owned()),
        ),
        (
            neha_record_sql::store::StoreError::CommitUnknown("lost".to_owned()),
            neha_record_sql::store::StoreError::CommitUnknown("lost".to_owned()),
        ),
        (
            neha_record_sql::store::StoreError::Closed,
            neha_record_sql::store::StoreError::Closed,
        ),
        (
            neha_record_sql::store::StoreError::Database("down".to_owned()),
            neha_record_sql::store::StoreError::Database("down".to_owned()),
        ),
    ];
    for (expected_error, actual_error) in errors {
        let expected = crate::commit::store_error(expected_error);
        let actual = ApiError::from(BotError::from_store_error(actual_error));
        assert_eq!(actual.code(), expected.code());
        assert_eq!(actual.message(), expected.message());
    }
}
