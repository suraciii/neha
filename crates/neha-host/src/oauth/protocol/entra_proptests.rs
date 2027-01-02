use proptest::prelude::*;
use proptest::test_runner::RngSeed;

use super::{
    MICROSOFT_CONSUMER_TENANT_ID, MicrosoftTenantMode, email_verified, microsoft_issuer_allowed,
    microsoft_issuer_tenant, microsoft_tenant_allowed,
};

fn config() -> ProptestConfig {
    ProptestConfig {
        cases: 128,
        failure_persistence: None,
        rng_seed: RngSeed::Fixed(0x4e65_6861_006b),
        ..ProptestConfig::default()
    }
}

fn guid() -> impl Strategy<Value = String> {
    (
        "[0-9a-fA-F]{8}",
        "[0-9a-fA-F]{4}",
        "[0-9a-fA-F]{4}",
        "[0-9a-fA-F]{4}",
        "[0-9a-fA-F]{12}",
    )
        .prop_map(|(a, b, c, d, e)| format!("{a}-{b}-{c}-{d}-{e}"))
}

fn tenant_guid_or_consumer() -> impl Strategy<Value = String> {
    prop_oneof![
        3 => guid(),
        1 => prop::bool::ANY.prop_map(|upper| {
            if upper {
                MICROSOFT_CONSUMER_TENANT_ID.to_ascii_uppercase()
            } else {
                MICROSOFT_CONSUMER_TENANT_ID.to_owned()
            }
        }),
    ]
}

fn tenant_mode() -> impl Strategy<Value = MicrosoftTenantMode> {
    prop_oneof![
        Just(MicrosoftTenantMode::Single),
        Just(MicrosoftTenantMode::Common),
        Just(MicrosoftTenantMode::Organizations),
        Just(MicrosoftTenantMode::Consumers),
    ]
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn microsoft_issuer_tenant_accepts_only_exact_https_guid_v2(
        tid in guid(),
        bad_scheme in prop_oneof![Just("http"), Just("ftp")],
        bad_host in prop_oneof![
            Just("evil.example"),
            Just("login.microsoftonline.com.evil.example"),
            Just("accounts.google.com"),
        ],
        port in 1_u16..=65_535,
        extra in "[a-z0-9]{1,8}",
        sentinel in prop_oneof![
            Just("common"),
            Just("organizations"),
            Just("consumers"),
            Just("{tenantid}"),
        ],
    ) {
        let valid = format!("https://login.microsoftonline.com/{tid}/v2.0");
        prop_assert_eq!(microsoft_issuer_tenant(&valid), Some(tid.to_ascii_lowercase()));

        // Sentinels, non-HTTPS, wrong host, explicit port, query, fragment,
        // userinfo, or extra path segments are never accepted.
        for bad in [
            format!("https://login.microsoftonline.com/{sentinel}/v2.0"),
            format!("{bad_scheme}://login.microsoftonline.com/{tid}/v2.0"),
            format!("https://{bad_host}/{tid}/v2.0"),
            format!("https://login.microsoftonline.com:{port}/{tid}/v2.0"),
            format!("https://login.microsoftonline.com/{tid}/v2.0?{extra}=1"),
            format!("https://login.microsoftonline.com/{tid}/v2.0#{extra}"),
            format!("https://{extra}@login.microsoftonline.com/{tid}/v2.0"),
            format!("https://login.microsoftonline.com/{tid}/v2.0/{extra}"),
            format!("https://login.microsoftonline.com/{tid}/v1.0"),
        ] {
            prop_assert_eq!(
                microsoft_issuer_tenant(&bad),
                None,
                "accepted bad issuer {:?}",
                bad
            );
        }
    }

    #[test]
    fn microsoft_tenant_binding_enforces_tid_match_and_mode_boundaries(
        tid in tenant_guid_or_consumer(),
        other_tid in tenant_guid_or_consumer(),
        same_as_expected in any::<bool>(),
        mode in tenant_mode(),
    ) {
        let issuer = format!("https://login.microsoftonline.com/{tid}/v2.0");
        let expected_tid = if same_as_expected {
            tid.to_ascii_uppercase()
        } else {
            other_tid.clone()
        };
        let expected = format!("https://login.microsoftonline.com/{expected_tid}/v2.0");
        let lower_tid = tid.to_ascii_lowercase();
        let lower_expected = expected_tid.to_ascii_lowercase();
        let lower_other = other_tid.to_ascii_lowercase();
        let is_consumer = lower_tid == MICROSOFT_CONSUMER_TENANT_ID;

        // Missing or mismatched `tid` is always rejected.
        prop_assert!(!microsoft_tenant_allowed(None, &issuer, mode));
        if lower_tid != lower_other {
            prop_assert!(!microsoft_tenant_allowed(Some(&other_tid), &issuer, mode));
        }

        // Consumer vs Organization vs Single mode separation (including mixed-case match).
        match mode {
            MicrosoftTenantMode::Single => {
                prop_assert_eq!(
                    microsoft_issuer_allowed(&issuer, &expected, mode),
                    lower_tid == lower_expected
                );
                prop_assert!(microsoft_tenant_allowed(Some(&tid), &issuer, mode));
                prop_assert!(microsoft_tenant_allowed(
                    Some(&tid.to_ascii_uppercase()),
                    &issuer,
                    mode,
                ));
            }
            MicrosoftTenantMode::Common => {
                prop_assert!(microsoft_issuer_allowed(&issuer, &expected, mode));
                prop_assert!(microsoft_tenant_allowed(Some(&tid), &issuer, mode));
            }
            MicrosoftTenantMode::Organizations => {
                prop_assert_eq!(microsoft_issuer_allowed(&issuer, &expected, mode), !is_consumer);
                prop_assert_eq!(microsoft_tenant_allowed(Some(&tid), &issuer, mode), !is_consumer);
            }
            MicrosoftTenantMode::Consumers => {
                prop_assert_eq!(microsoft_issuer_allowed(&issuer, &expected, mode), is_consumer);
                prop_assert_eq!(microsoft_tenant_allowed(Some(&tid), &issuer, mode), is_consumer);
            }
        }

        // Consumer GUID explicitly checked on both issuer and tenant checks.
        let consumer_issuer = format!(
            "https://login.microsoftonline.com/{MICROSOFT_CONSUMER_TENANT_ID}/v2.0"
        );
        prop_assert!(microsoft_issuer_allowed(
            &consumer_issuer,
            &expected,
            MicrosoftTenantMode::Consumers,
        ));
        prop_assert!(!microsoft_issuer_allowed(
            &consumer_issuer,
            &expected,
            MicrosoftTenantMode::Organizations,
        ));
        prop_assert!(microsoft_tenant_allowed(
            Some(MICROSOFT_CONSUMER_TENANT_ID),
            &consumer_issuer,
            MicrosoftTenantMode::Consumers,
        ));
        prop_assert!(!microsoft_tenant_allowed(
            Some(MICROSOFT_CONSUMER_TENANT_ID),
            &consumer_issuer,
            MicrosoftTenantMode::Organizations,
        ));
    }

    #[test]
    fn microsoft_email_verified_requires_proof_for_org_accounts(
        tid in prop::option::of(tenant_guid_or_consumer()),
        mode in tenant_mode(),
        xms_edov in prop::option::of(any::<bool>()),
        claimed in prop::option::of(any::<bool>()),
        email in prop::option::of(prop_oneof![Just("user@example.com".to_owned()), Just("   ".to_owned())]),
    ) {
        let result = email_verified(
            Some(mode),
            tid.as_deref(),
            xms_edov,
            email.as_deref(),
            claimed,
        );
        let has_email = email.as_deref().is_some_and(|e| !e.trim().is_empty());
        let is_personal = tid
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case(MICROSOFT_CONSUMER_TENANT_ID));

        if !has_email {
            prop_assert_eq!(result, Some(false));
        } else if !is_personal && claimed != Some(true) && xms_edov != Some(true) {
            // Multi-tenant org accounts (and tokens missing `tid`) with neither
            // `email_verified: true` nor `xms_edov: true` must never be treated as verified.
            prop_assert_eq!(result, Some(false));
        } else {
            prop_assert_eq!(result, Some(true));
        }

        // Non-Microsoft providers pass `claimed` through verbatim.
        prop_assert_eq!(
            email_verified(None, tid.as_deref(), xms_edov, email.as_deref(), claimed),
            claimed
        );
    }
}
