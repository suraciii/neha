//! The first-layer admission gate.

use super::super::*;
use super::test_support::*;
use neha::id::Id;

#[tokio::test]
async fn an_inactive_member_is_refused_only_when_the_gate_checks_it() {
    let space = TestSpace::open().await;
    let acting = Id::new();
    let context = inactive_member_context(&space);

    let refused = admit_write_gate(&context, acting, true)
        .await
        .expect_err("the acting member is gone");
    assert_eq!(refused.code(), ErrorCode::Forbidden);
    assert!(
        refused
            .to_string()
            .contains("no longer a Member of this Space"),
        "{refused}"
    );
    // A caller that already proved the Member (or cannot, for a departure)
    // skips only this check.
    assert!(
        admit_write_gate(&context, acting, false).await.is_ok(),
        "check_member=false owns the Membership check elsewhere"
    );
}
