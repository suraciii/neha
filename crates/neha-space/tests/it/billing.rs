//! Billing rules and SQLite-backed ledger integration tests.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use neha::id::Id;
use neha::role::Role;
use neha::surface::{AccountCreditSummary, MemberQuotaMode, UsagePeriod, UsageQueryScope};
use neha::time::Timestamp;
use neha::usage::{
    ComputePolicy, ModelPricing, PricingStatus, ProviderScope, Usage, UsageCallKind,
    UsageKindFilter,
};
use neha_record::billing::*;
use neha_record::state::State;
use neha_space::home::Home;
use neha_space::seam::DelegatedModels;
use neha_space::test_support::workers::{billing_notifier_weak, take_billing_recheck};
use neha_space::workers::{WorkerConfig, WorkerRuntime};

mod tests {
    use super::*;

    #[test]
    fn deployment_scope_ignores_upstream_reported_cost() {
        let pricing = ModelPricing {
            input: 2_000_000,
            output: 4_000_000,
            cache_read: None,
            cache_write: None,
            reasoning: None,
            context_over_200k: None,
            audio_input_per_minute: None,
            tts_per_million_chars: None,

            web_search_per_1k: None,
            realtime: None,
        };
        let usage = Usage {
            uncached_input: 500_000,
            output: 250_000,
            ..Usage::default()
        };
        let (cost, _, status) =
            calculate_call_billing(ProviderScope::Deployment, Some(&pricing), usage, Some(999));
        assert_eq!(cost, 2_000_000);
        assert_eq!(status, PricingStatus::Priced);

        let (space_cost, _, space_status) =
            calculate_call_billing(ProviderScope::Space, Some(&pricing), usage, Some(999));
        assert_eq!(space_cost, 999);
        assert_eq!(space_status, PricingStatus::Reported);
    }

    #[test]
    fn quota_status_detects_low_and_exhausted_boundaries() {
        let now = Timestamp::now();
        let policy = StoredQuotaPolicy {
            default_monthly_limit_micro_usd: Some(20_000_000),
            ..StoredQuotaPolicy::default()
        };
        let ok = resolve_member_quota_status(now, &policy, None, 15_000_000);
        assert!(!ok.low_quota);
        assert!(!ok.exhausted);

        let low = resolve_member_quota_status(now, &policy, None, 16_500_000);
        assert!(low.low_quota);
        assert!(!low.exhausted);

        let full = resolve_member_quota_status(now, &policy, None, 20_000_000);
        assert!(!full.low_quota);
        assert!(full.exhausted);

        let unlimited = StoredMemberQuota {
            user_id: Id::new(),
            mode: MemberQuotaMode::Unlimited,
            monthly_limit_micro_usd: None,
            updated_at: 0,
            updated_by: Id::new(),
        };
        let exempt = resolve_member_quota_status(now, &policy, Some(&unlimited), 500_000_000);
        assert!(exempt.limit_micro_usd.is_none());
        assert!(!exempt.exhausted);
    }

    #[test]
    fn deployment_error_sanitizer_is_fail_closed() {
        assert_eq!(
            sanitize_deployment_model_error("invalid_argument", "Insufficient Balance"),
            DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE
        );
        assert_eq!(
            sanitize_deployment_model_error("invalid_argument", "invalid x-api-key: sk-123"),
            DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE
        );
        assert_eq!(
            sanitize_deployment_model_error("unavailable", "organization org-abc suspended"),
            DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE
        );
        assert_eq!(
            sanitize_deployment_model_error("context_too_large", "prompt exceeds context window"),
            "prompt exceeds context window"
        );
    }

    #[tokio::test]
    async fn resumed_run_and_repeated_compaction_meters_never_collide() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = Home::open(dir.path()).expect("open home");
        let store = Arc::new(
            neha_record_sql::store::Store::open_fast_for_test(&home)
                .await
                .expect("sqlite store"),
        );
        let clock: Arc<dyn neha_record::clock::Clock> = Arc::new(neha_space::clock::SystemClock);
        let user_id = Id::new();
        let bot_id = Id::new();
        let run_id = Id::new();
        let provider_id = Id::new();
        let model_id = Id::new();
        let pricing = ModelPricing {
            input: 10_000_000, // $10/1M
            output: 20_000_000,
            cache_read: None,
            cache_write: None,
            reasoning: None,
            context_over_200k: None,
            audio_input_per_minute: None,
            tts_per_million_chars: None,

            web_search_per_1k: None,
            realtime: None,
        };
        let call_usage = Usage {
            uncached_input: 1_000, // $0.01 = 10_000 micro-USD
            ..Usage::default()
        };

        let meter_before_pause = RunUsageMeter::new(
            store.backend(),
            Arc::clone(&clock),
            None,
            None,
            user_id,
            bot_id,
            "Bot".to_owned(),
            run_id,
            UsageCallKind::Chat,
            ProviderScope::Space,
            provider_id,
            "Space Provider".to_owned(),
            model_id,
            "gpt-test".to_owned(),
            Some(pricing.clone()),
        );
        meter_before_pause.record_attempt(0, call_usage, None).await;
        // Pre-run and mid-run compaction meters derived from the same Run must not collide.
        let compact_a = meter_before_pause.for_compaction();
        let compact_b = meter_before_pause.for_compaction();
        compact_a.record_attempt(0, call_usage, None).await;
        compact_b.record_attempt(0, call_usage, None).await;

        // Fresh meter created on Run resume (after Approval/Question/recovery) for the same run_id.
        let meter_after_resume = RunUsageMeter::new(
            store.backend(),
            clock,
            None,
            None,
            user_id,
            bot_id,
            "Bot".to_owned(),
            run_id,
            UsageCallKind::Chat,
            ProviderScope::Space,
            provider_id,
            "Space Provider".to_owned(),
            model_id,
            "gpt-test".to_owned(),
            Some(pricing),
        );
        meter_after_resume.record_attempt(0, call_usage, None).await;

        let rows = store
            .usage_records(Some(user_id), None, false)
            .await
            .expect("read usage_records");
        assert_eq!(
            rows.len(),
            4,
            "all 4 calls must persist without key collision"
        );
        let unique_keys: HashSet<&str> = rows.iter().map(|r| r.idempotency_key.as_str()).collect();
        assert_eq!(unique_keys.len(), 4);
        let month = Timestamp::now().utc_month_key();
        let spent = store
            .member_month_space_spend(user_id, &month, true)
            .await
            .expect("month spend");
        assert_eq!(spent, 40_000, "all 4 calls ($0.01 each) must accumulate");
    }

    #[tokio::test]
    async fn a_group_mid_run_limit_refusal_hides_the_members_amounts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = Home::open(dir.path()).expect("open home");
        let store = Arc::new(
            neha_record_sql::store::Store::open_fast_for_test(&home)
                .await
                .expect("sqlite store"),
        );
        let clock: Arc<dyn neha_record::clock::Clock> = Arc::new(neha_space::clock::SystemClock);
        let user_id = Id::new();
        let now = Timestamp::now();
        store
            .set_quota_policy(&StoredQuotaPolicy {
                default_monthly_limit_micro_usd: Some(10_000),
                ..StoredQuotaPolicy::default()
            })
            .await
            .expect("the quota policy");
        store
            .record_usage(&summary_model_row(user_id, &now.date(), 10_000))
            .await
            .expect("the month already spent its limit");
        let pricing = ModelPricing {
            input: 1_000_000,
            output: 2_000_000,
            cache_read: None,
            cache_write: None,
            reasoning: None,
            context_over_200k: None,
            audio_input_per_minute: None,
            tts_per_million_chars: None,

            web_search_per_1k: None,
            realtime: None,
        };
        let meter = |call_kind| {
            RunUsageMeter::new(
                store.backend(),
                Arc::clone(&clock),
                None,
                None,
                user_id,
                Id::new(),
                "Bot".to_owned(),
                Id::new(),
                call_kind,
                ProviderScope::Space,
                Id::new(),
                "Space Provider".to_owned(),
                Id::new(),
                "priced-model".to_owned(),
                Some(pricing.clone()),
            )
        };

        let chat = meter(UsageCallKind::Chat);
        let private = chat
            .begin_attempt(CallEstimate::default())
            .await
            .expect_err("the monthly limit is exhausted");
        assert!(
            private.contains("$0.01"),
            "a private Chat may show the Member's amounts: {private}"
        );

        let group = meter(UsageCallKind::Group);
        let hidden = group
            .begin_attempt(CallEstimate::default())
            .await
            .expect_err("the monthly limit is exhausted");
        assert!(
            !hidden.contains('$'),
            "a Group refusal must not carry the Member's amounts: {hidden}"
        );
        assert!(hidden.contains("limit was reached"), "{hidden}");
    }

    #[tokio::test]
    async fn a_background_compaction_meter_skips_below_a_fifth_of_the_member_budget() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = Home::open(dir.path()).expect("open home");
        let store = Arc::new(
            neha_record_sql::store::Store::open_fast_for_test(&home)
                .await
                .expect("sqlite store"),
        );
        let clock: Arc<dyn neha_record::clock::Clock> = Arc::new(neha_space::clock::SystemClock);
        let user_id = Id::new();
        let now = Timestamp::now();
        store
            .set_quota_policy(&StoredQuotaPolicy {
                default_monthly_limit_micro_usd: Some(10_000),
                ..StoredQuotaPolicy::default()
            })
            .await
            .expect("the quota policy");
        store
            .record_usage(&summary_model_row(user_id, &now.date(), 8_001))
            .await
            .expect("less than a fifth of the month remains");
        let pricing = ModelPricing {
            input: 1_000_000,
            output: 1_000_000,
            ..ModelPricing::free()
        };
        let meter = RunUsageMeter::new(
            store.backend(),
            Arc::clone(&clock),
            None,
            None,
            user_id,
            Id::new(),
            "Bot".to_owned(),
            Id::new(),
            UsageCallKind::Compaction,
            ProviderScope::Space,
            Id::new(),
            "Space Provider".to_owned(),
            Id::new(),
            "priced-model".to_owned(),
            Some(pricing),
        );

        let skipped = meter
            .for_background_compaction()
            .begin_attempt(CallEstimate::default())
            .await
            .expect_err("a background compaction yields quietly below a fifth");
        assert_eq!(skipped, QuotaRefusal::LowBudgetSkipped.message());
        assert!(
            meter
                .for_compaction()
                .begin_attempt(CallEstimate::default())
                .await
                .is_ok(),
            "a foreground compaction is still admitted below a fifth"
        );
    }

    #[test]
    fn unsynced_deployment_tracking_is_scoped_per_space() {
        let space_a = UnsyncedDeploymentFlag::new();
        let space_b = UnsyncedDeploymentFlag::new();
        space_a.mark();
        space_b.mark();
        assert!(space_a.is_marked());
        assert!(space_b.is_marked());

        space_b.clear();
        assert!(
            space_a.is_marked(),
            "reconciling Space B must not clear Space A's deferred debit flag"
        );
        assert!(!space_b.is_marked());

        space_a.clear();
        assert!(!space_a.is_marked());
    }

    pub(super) struct StubDelegatedModels {
        pub(super) credit: Mutex<Result<Option<AccountCreditSummary>, String>>,
        /// The credit this seam reports after one Hosted Compute debit lands.
        pub(super) credit_after_compute_debit: Mutex<Option<AccountCreditSummary>>,
        pub(super) compute_policy: Mutex<ComputePolicy>,
        pub(super) debit_ok: Mutex<bool>,
        pub(super) catalog: Mutex<neha_space::seam::DeploymentModelCatalog>,
        pub(super) recorded_debits: Mutex<Vec<neha_space::seam::DeploymentUsageDebit>>,
        pub(super) recorded_compute_debits: Mutex<Vec<neha_space::seam::ComputeUsageDebit>>,
    }

    impl DelegatedModels for StubDelegatedModels {
        fn catalog(
            &self,
            _space_id: Id,
            _subject: Option<String>,
        ) -> neha_space::seam::BoxFuture<'_, Result<neha_space::seam::DeploymentModelCatalog, String>>
        {
            let catalog = self.catalog.lock().unwrap().clone();
            Box::pin(async move { Ok(catalog) })
        }

        fn resolve_runtime(
            &self,
            _space_id: Id,
            _model_id: Id,
        ) -> neha_space::seam::BoxFuture<
            '_,
            Result<Option<neha_space::seam::DeploymentModelRuntime>, String>,
        > {
            Box::pin(async { Ok(None) })
        }

        fn account_credit(
            &self,
            _space_id: Id,
            _subject: Option<String>,
        ) -> neha_space::seam::BoxFuture<'_, Result<Option<AccountCreditSummary>, String>> {
            let result = self.credit.lock().unwrap().clone();
            Box::pin(async move { result })
        }

        fn record_debit(
            &self,
            debit: neha_space::seam::DeploymentUsageDebit,
        ) -> neha_space::seam::BoxFuture<'_, Result<(), String>> {
            let ok = *self.debit_ok.lock().unwrap();
            if ok {
                self.recorded_debits.lock().unwrap().push(debit);
                Box::pin(async { Ok(()) })
            } else {
                Box::pin(async { Err("host db unreachable".to_owned()) })
            }
        }

        fn compute_policy(
            &self,
            _space_id: Id,
        ) -> neha_space::seam::BoxFuture<'_, Result<ComputePolicy, String>> {
            let policy = *self.compute_policy.lock().unwrap();
            Box::pin(async move { Ok(policy) })
        }

        fn record_compute_debit(
            &self,
            debit: neha_space::seam::ComputeUsageDebit,
        ) -> neha_space::seam::BoxFuture<'_, Result<AccountCreditSummary, String>> {
            self.recorded_compute_debits.lock().unwrap().push(debit);
            let updated = self.credit_after_compute_debit.lock().unwrap().clone();
            match updated {
                Some(summary) => {
                    *self.credit.lock().unwrap() = Ok(Some(summary.clone()));
                    Box::pin(async move { Ok(summary) })
                }
                None => Box::pin(async { Err("host db unreachable".to_owned()) }),
            }
        }
    }

    #[tokio::test]
    async fn unsynced_deployment_spend_deducted_reconciles_model_id_and_separates_store_unavailable()
     {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = Arc::new(
            neha_record_sql::store::Store::open_fast_for_test(&home)
                .await
                .unwrap(),
        );
        let space_id = Id::new();
        let provider_id = Id::new();
        let model_id = Id::new();
        let user_id = Id::new();
        let now = Timestamp::now();

        let catalog = neha_space::seam::DeploymentModelCatalog {
            providers: Vec::new(),
            models: vec![neha_record::state::ModelView {
                id: model_id,
                provider: provider_id,
                name: "hosted-pro".to_owned(),
                context_limit: 128_000,
                max_output: 8_192,
                reads_images: false,
                thinks: false,
                tools: true,
                thinking: None,
                thinking_levels: Vec::new(),
                source: None,
                overrides: None,
                display_name: None,
                status: None,
                release_date: None,
                speech: None,
                metadata_unavailable: None,
                field_sources: None,
                pricing: Some(ModelPricing::free()),
                scope: ProviderScope::Deployment,
                is_default: true,
                realtime: None,
            }],
            default_model_id: Some(model_id),
            funded: true,
            ever_funded: true,

            web_search: Default::default(),
        };
        let stub = Arc::new(StubDelegatedModels {
            credit: Mutex::new(Ok(Some(build_credit_summary(1_000_000, 0, false, false)))),
            credit_after_compute_debit: Mutex::new(None),
            compute_policy: Mutex::new(ComputePolicy::free()),
            debit_ok: Mutex::new(false),
            catalog: Mutex::new(catalog),
            recorded_debits: Mutex::new(Vec::new()),
            recorded_compute_debits: Mutex::new(Vec::new()),
        });
        let delegated: Arc<dyn DelegatedModels> = stub.clone();

        // Persist an unsynced $1.00 Deployment row locally (simulating a deferred Host debit).
        let row_id = Id::new();
        store
            .record_usage(&UsageRecordRow {
                id: row_id,
                idempotency_key: format!("run:chat:1:a0:{row_id}"),
                created_at: now.as_microseconds(),
                month_key: now.utc_month_key(),
                day_key: now.date(),
                acting_user_id: user_id,
                bot_id: None,
                bot_name: None,
                run_id: None,
                call_kind: UsageCallKind::Chat,
                provider_scope: ProviderScope::Deployment,
                provider_id,
                provider_name: "Hosted".to_owned(),
                model_name: "hosted-pro".to_owned(),
                usage: Usage {
                    uncached_input: 500_000,
                    ..Usage::default()
                },
                cost_micro_usd: 1_000_000,
                cache_savings_micro_usd: 0,
                pricing_status: PricingStatus::Priced,
                deployment_synced: false,
            })
            .await
            .unwrap();

        // Even though Host DB still reports $1.00 remaining, check_quota_allowed subtracts
        // the unsynced local $1.00 spend and refuses with AccountCreditExhausted.
        let refusal = check_quota_allowed(QuotaCheckContext {
            store: store.backend().as_ref(),
            delegated_models: Some(&delegated),
            space_id: Some(space_id),
            subject_resolver: None,
            reservations: None,
            unsynced_deployment: None,
            worker_runtime: None,
            scope: ProviderScope::Deployment,
            model_name: "hosted-pro",
            model_priced: true,
            acting_user: user_id,
            skip_when_low_budget: false,
            now,
        })
        .await
        .unwrap_err();
        assert_eq!(
            refusal,
            QuotaRefusal::AccountCreditExhausted {
                granted_micro_usd: 1_000_000,
                spent_micro_usd: 1_000_000,
                for_owner: true,
            }
        );

        // Transient Control Plane credit read error maps to StoreUnavailable, NOT DeploymentPaused.
        *stub.credit.lock().unwrap() = Err("postgres connection reset".to_owned());
        let transient = check_quota_allowed(QuotaCheckContext {
            store: store.backend().as_ref(),
            delegated_models: Some(&delegated),
            space_id: Some(space_id),
            subject_resolver: None,
            reservations: None,
            unsynced_deployment: None,
            worker_runtime: None,
            scope: ProviderScope::Deployment,
            model_name: "hosted-pro",
            model_priced: true,
            acting_user: user_id,
            skip_when_low_budget: false,
            now,
        })
        .await
        .unwrap_err();
        assert_eq!(transient, QuotaRefusal::StoreUnavailable);

        // Once Host DB recovers, reconciliation replays the debit with model_id resolved
        // from the catalog and clears unsynced local spend to zero.
        *stub.debit_ok.lock().unwrap() = true;
        reconcile_unsynced_deployment_usage(
            store.backend().as_ref(),
            &delegated,
            space_id,
            None,
            None,
            None,
        )
        .await;
        assert_eq!(
            store
                .unsynced_deployment_spend_micro_usd(None)
                .await
                .unwrap(),
            0
        );
        let debits = stub.recorded_debits.lock().unwrap();
        assert_eq!(debits.len(), 1);
        assert_eq!(debits[0].model_id, Some(model_id));
    }

    fn app_credit(granted_micro_usd: u64, spent_micro_usd: u64) -> AccountCreditSummary {
        build_credit_summary(granted_micro_usd, spent_micro_usd, false, false)
    }

    #[tokio::test]
    async fn compute_admission_reconciles_both_ledgers_and_rereads_credit() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = Arc::new(
            neha_record_sql::store::Store::open_fast_for_test(&home)
                .await
                .unwrap(),
        );
        let space_id = Id::new();
        let owner = Id::new();
        let now = Timestamp::now();
        let unsynced_compute = || ComputeUsageRecordRow {
            id: Id::new(),
            idempotency_key: format!("compute:{space_id}:{}", Id::new()),
            created_at: now.as_microseconds(),
            month_key: now.utc_month_key(),
            day_key: now.date(),
            owner_user_id: owner,
            computer_id: Id::new(),
            computer_name: "Computer".to_owned(),
            is_default: true,
            session_id: "session".to_owned(),
            slice_index: 0,
            duration_seconds: 60,
            billing_scope: ComputeBillingScope::Deployment,
            rate_micro_usd_per_hour: 60_000,
            cost_micro_usd: 60_000,
            deployment_synced: false,
        };
        store
            .record_compute_usage(unsynced_compute())
            .await
            .unwrap();
        assert!(store.unsynced_deployment_pending().await.unwrap());

        let stub = Arc::new(StubDelegatedModels {
            credit: Mutex::new(Ok(Some(app_credit(1_000_000, 0)))),
            // The replay itself exhausts the balance: a stale pre-reconcile
            // snapshot would still admit the Computer owner.
            credit_after_compute_debit: Mutex::new(Some(app_credit(1_000_000, 1_000_000))),
            compute_policy: Mutex::new(ComputePolicy {
                rate_micro_usd_per_hour: 60_000,
                paused: false,
            }),
            debit_ok: Mutex::new(true),
            catalog: Mutex::new(neha_space::seam::DeploymentModelCatalog::default()),
            recorded_debits: Mutex::new(Vec::new()),
            recorded_compute_debits: Mutex::new(Vec::new()),
        });
        let delegated: Arc<dyn DelegatedModels> = stub.clone();
        let backend: &dyn neha_record_sql::store::RecordBackend = &**store;
        let compute_ctx = || ComputeCheckContext {
            store: backend,
            delegated_models: Some(&delegated),
            space_id: Some(space_id),
            subject_resolver: None,
            owner,
            acting_user: owner,
            now,
            fixed_policy: ComputePolicy::free(),
            pricing: None,
            worker_runtime: None,
            unsynced_deployment: None,
        };
        let refusal = check_compute_allowed(compute_ctx()).await.unwrap_err();
        assert_eq!(
            refusal,
            ComputeRefusal::AccountCreditExhausted {
                granted_micro_usd: 1_000_000,
                spent_micro_usd: 1_000_000,
                for_owner: true,
            },
            "admission must read the credit after the replayed debit lands"
        );
        assert_eq!(stub.recorded_compute_debits.lock().unwrap().len(), 1);
        assert!(
            store.unsynced_compute_usage().await.unwrap().is_empty(),
            "reconciled Compute rows are marked synced"
        );

        // The reverse direction: a Model quota check replays a deferred Compute
        // row it did not write itself.
        *stub.credit.lock().unwrap() = Ok(Some(app_credit(2_000_000, 0)));
        *stub.credit_after_compute_debit.lock().unwrap() = Some(app_credit(2_000_000, 60_000));
        store
            .record_compute_usage(unsynced_compute())
            .await
            .unwrap();
        check_quota_allowed(QuotaCheckContext {
            store: store.backend().as_ref(),
            delegated_models: Some(&delegated),
            space_id: Some(space_id),
            subject_resolver: None,
            reservations: None,
            unsynced_deployment: None,
            worker_runtime: None,
            scope: ProviderScope::Deployment,
            model_name: "hosted-pro",
            model_priced: true,
            acting_user: owner,
            skip_when_low_budget: false,
            now,
        })
        .await
        .expect("a funded Account admits the Model call");
        assert!(
            store.unsynced_compute_usage().await.unwrap().is_empty(),
            "evaluate_quota must replay deferred Compute slices"
        );

        // And the Compute admission seam replays a deferred Model row.
        store
            .record_usage(&UsageRecordRow {
                id: Id::new(),
                idempotency_key: format!("{space_id}:run:chat:0"),
                created_at: now.as_microseconds(),
                month_key: now.utc_month_key(),
                day_key: now.date(),
                acting_user_id: owner,
                bot_id: None,
                bot_name: None,
                run_id: None,
                call_kind: UsageCallKind::Chat,
                provider_scope: ProviderScope::Deployment,
                provider_id: Id::new(),
                provider_name: "Hosted".to_owned(),
                model_name: "hosted-pro".to_owned(),
                usage: Usage::default(),
                cost_micro_usd: 1_000,
                cache_savings_micro_usd: 0,
                pricing_status: PricingStatus::Priced,
                deployment_synced: false,
            })
            .await
            .unwrap();
        *stub.credit.lock().unwrap() = Ok(Some(app_credit(2_000_000, 0)));
        check_compute_allowed(compute_ctx())
            .await
            .expect("the funded Account admits the Computer");
        assert_eq!(stub.recorded_debits.lock().unwrap().len(), 1);
        assert_eq!(
            store
                .unsynced_deployment_spend_micro_usd(None)
                .await
                .unwrap(),
            0,
            "check_compute_allowed must replay deferred Model rows"
        );
    }

    #[test]
    fn model_only_period_spend_does_not_double_count_compute() {
        let user = Id::new();
        // The quota authority counts Model + Hosted Compute together.
        let month_spend = HashMap::from([(user, 400_000)]);
        let compute = HashMap::from([(
            user,
            MemberComputeTotals {
                cost_micro_usd: 100_000,
                seconds: 3_600,
                sessions: 1,
            },
        )]);
        let period = model_period_spend_by_member(&month_spend, &compute);
        assert_eq!(period[&user].0, 300_000);

        let mut state = State::default();
        state.users.insert(
            user,
            neha_record::state::UserView {
                id: user,
                display_name: "Member".to_owned(),
                role: Role::Member,
                authenticator: false,
            },
        );
        let rows = build_member_usage_rows(
            &state,
            &StoredQuotaPolicy::default(),
            &[],
            &month_spend,
            &compute,
            &period,
            Timestamp::now(),
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].period_spent_micro_usd, rows[0].month_spent_micro_usd,
            "reported period spend must equal the quota month spend"
        );
        assert_eq!(rows[0].period_spent_micro_usd, 400_000);
        assert_eq!(rows[0].compute_cost_micro_usd, 100_000);
    }

    #[tokio::test]
    async fn concurrent_quota_reservations_admit_one_block_second_and_release_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = Arc::new(
            neha_record_sql::store::Store::open_fast_for_test(&home)
                .await
                .unwrap(),
        );
        let reservations = Arc::new(QuotaReservations::default());
        let user_id = Id::new();
        let now = Timestamp::now();

        // Member has $0.15 remaining; a single call estimates $0.20.
        store
            .set_quota_policy(&StoredQuotaPolicy {
                default_monthly_limit_micro_usd: Some(150_000),
                ..StoredQuotaPolicy::default()
            })
            .await
            .unwrap();

        let backend: &dyn neha_record_sql::store::RecordBackend = &**store;
        let make_ctx = || QuotaCheckContext {
            store: backend,
            delegated_models: None,
            space_id: None,
            subject_resolver: None,
            reservations: Some(&reservations),
            unsynced_deployment: None,
            worker_runtime: None,
            scope: ProviderScope::Space,
            model_name: "priced-model",
            model_priced: true,
            acting_user: user_id,
            skip_when_low_budget: false,
            now,
        };

        // Call 1: remaining > 0 and active == 0 -> admitted!
        let guard1 = check_and_reserve_quota(make_ctx(), 200_000)
            .await
            .expect("first in-flight call must be admitted")
            .expect("guard acquired");
        assert_eq!(reservations.member_snapshot(user_id), (200_000, 1));

        // Call 2 concurrently: reservation covers remaining -> refused!
        let blocked = check_and_reserve_quota(make_ctx(), 200_000)
            .await
            .unwrap_err();
        assert!(matches!(blocked, QuotaRefusal::MemberLimitExceeded { .. }));
        // Preflight check also sees active reservation.
        assert!(matches!(
            check_quota_allowed(make_ctx()).await.unwrap_err(),
            QuotaRefusal::MemberLimitExceeded { .. }
        ));

        // Drop guard1 -> reservation releases immediately and Call 3 is admitted!
        drop(guard1);
        assert_eq!(reservations.member_snapshot(user_id), (0, 0));
        let guard3 = check_and_reserve_quota(make_ctx(), 200_000)
            .await
            .expect("admitted again after guard dropped");
        drop(guard3);

        // Same invariant holds for Deployment credit balance across concurrent Members.
        let space_id = Id::new();
        let stub = Arc::new(StubDelegatedModels {
            credit: Mutex::new(Ok(Some(build_credit_summary(150_000, 0, false, false)))),
            credit_after_compute_debit: Mutex::new(None),
            compute_policy: Mutex::new(ComputePolicy::free()),
            debit_ok: Mutex::new(true),
            catalog: Mutex::new(neha_space::seam::DeploymentModelCatalog::default()),
            recorded_debits: Mutex::new(Vec::new()),
            recorded_compute_debits: Mutex::new(Vec::new()),
        });
        let delegated: Arc<dyn DelegatedModels> = stub;
        store
            .set_quota_policy(&StoredQuotaPolicy::default())
            .await
            .unwrap();
        let backend: &dyn neha_record_sql::store::RecordBackend = &**store;
        let dep_ctx = |uid| QuotaCheckContext {
            store: backend,
            delegated_models: Some(&delegated),
            space_id: Some(space_id),
            subject_resolver: None,
            reservations: Some(&reservations),
            unsynced_deployment: None,
            worker_runtime: None,
            scope: ProviderScope::Deployment,
            model_name: "hosted-pro",
            model_priced: true,
            acting_user: uid,
            skip_when_low_budget: false,
            now,
        };
        let dep_user = Id::new();
        let dep_guard1 = check_and_reserve_quota(dep_ctx(dep_user), 200_000)
            .await
            .expect("first Deployment call admitted")
            .expect("deployment guard");
        assert_eq!(reservations.deployment_snapshot(dep_user), (200_000, 1));
        let dep_blocked = check_and_reserve_quota(dep_ctx(dep_user), 200_000)
            .await
            .unwrap_err();
        assert!(matches!(
            dep_blocked,
            QuotaRefusal::AccountCreditExhausted { .. }
        ));
        drop(dep_guard1);
        assert_eq!(reservations.deployment_snapshot(dep_user), (0, 0));
    }

    #[tokio::test]
    async fn a_skippable_call_yields_only_inside_the_last_fifth_of_its_budget() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = Arc::new(
            neha_record_sql::store::Store::open_fast_for_test(&home)
                .await
                .unwrap(),
        );
        let user_id = Id::new();
        let now = Timestamp::now();
        const LIMIT: u64 = 20_000_000;

        let month = now.utc_month_key();
        let spend_row = |cost_micro_usd| UsageRecordRow {
            id: Id::new(),
            idempotency_key: format!("seed:{}", Id::new()),
            created_at: now.as_microseconds(),
            month_key: month.clone(),
            day_key: now.date(),
            acting_user_id: user_id,
            bot_id: None,
            bot_name: None,
            run_id: None,
            call_kind: UsageCallKind::Chat,
            provider_scope: ProviderScope::Space,
            provider_id: Id::new(),
            provider_name: "Space".to_owned(),
            model_name: "custom-llm".to_owned(),
            usage: Usage::default(),
            cost_micro_usd,
            cache_savings_micro_usd: 0,
            pricing_status: PricingStatus::Priced,
            deployment_synced: true,
        };
        let check = |skip_when_low_budget| {
            let store = Arc::clone(&store);
            async move {
                check_quota_allowed(QuotaCheckContext {
                    store: store.backend().as_ref(),
                    delegated_models: None,
                    space_id: None,
                    subject_resolver: None,
                    reservations: None,
                    unsynced_deployment: None,
                    worker_runtime: None,
                    scope: ProviderScope::Space,
                    model_name: "custom-llm",
                    model_priced: true,
                    acting_user: user_id,
                    skip_when_low_budget,
                    now,
                })
                .await
            }
        };

        // No limit at all: a skippable call runs, because there is no budget to
        // fall below.
        assert!(check(true).await.is_ok(), "an unlimited month never skips");

        store
            .set_quota_policy(&StoredQuotaPolicy {
                default_monthly_limit_micro_usd: Some(LIMIT),
                ..StoredQuotaPolicy::default()
            })
            .await
            .unwrap();
        store.record_usage(&spend_row(LIMIT / 5 + 1)).await.unwrap();
        // Four fifths and change remaining: a full-budget answer.
        assert!(
            check(true).await.is_ok(),
            "a call well above the last fifth must run"
        );

        // Spend down to exactly a fifth remaining. The line is "less than a
        // fifth", so this call still runs and the next micro-USD crosses it.
        store
            .record_usage(&spend_row(LIMIT - LIMIT / 5 - (LIMIT / 5 + 1)))
            .await
            .unwrap();
        assert_eq!(
            store
                .member_month_space_spend(user_id, &month, true)
                .await
                .unwrap(),
            LIMIT - LIMIT / 5,
            "the fixture landed exactly a fifth below the limit"
        );
        assert!(
            check(true).await.is_ok(),
            "exactly a fifth remaining is not yet low"
        );
        store.record_usage(&spend_row(1)).await.unwrap();
        assert_eq!(
            check(true).await.unwrap_err(),
            QuotaRefusal::LowBudgetSkipped,
            "a skippable call yields below a fifth"
        );
        // A User-visible call keeps spending the last fifth: only the calls
        // that opted in yield.
        assert!(
            check(false).await.is_ok(),
            "a User-visible call still runs on the last fifth"
        );

        // Fully spent: the skippable call still yields quietly, while the loud
        // refusal stays available to every other call.
        store.record_usage(&spend_row(LIMIT / 5)).await.unwrap();
        assert_eq!(
            check(true).await.unwrap_err(),
            QuotaRefusal::LowBudgetSkipped
        );
        assert!(matches!(
            check(false).await.unwrap_err(),
            QuotaRefusal::MemberLimitExceeded { .. }
        ));

        // An Unlimited override has no limit to fall below.
        store
            .set_member_quota(&StoredMemberQuota {
                user_id,
                mode: MemberQuotaMode::Unlimited,
                monthly_limit_micro_usd: None,
                updated_at: now.as_microseconds(),
                updated_by: user_id,
            })
            .await
            .unwrap();
        assert!(
            check(true).await.is_ok(),
            "an Unlimited Member never skips a call"
        );
    }

    #[tokio::test]
    async fn a_skippable_call_yields_below_a_fifth_of_deployment_credit_but_never_a_personal_model()
    {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = Arc::new(
            neha_record_sql::store::Store::open_fast_for_test(&home)
                .await
                .unwrap(),
        );
        let space_id = Id::new();
        let user_id = Id::new();
        let now = Timestamp::now();
        const GRANTED: u64 = 10_000_000;

        let stub = Arc::new(StubDelegatedModels {
            credit: Mutex::new(Ok(Some(app_credit(GRANTED, GRANTED - 1_999_999)))),
            credit_after_compute_debit: Mutex::new(None),
            compute_policy: Mutex::new(ComputePolicy::free()),
            debit_ok: Mutex::new(true),
            catalog: Mutex::new(neha_space::seam::DeploymentModelCatalog::default()),
            recorded_debits: Mutex::new(Vec::new()),
            recorded_compute_debits: Mutex::new(Vec::new()),
        });
        let delegated: Arc<dyn DelegatedModels> = stub.clone();
        let check = |scope, skip_when_low_budget| {
            let delegated = Arc::clone(&delegated);
            let store = Arc::clone(&store);
            async move {
                check_quota_allowed(QuotaCheckContext {
                    store: store.backend().as_ref(),
                    delegated_models: Some(&delegated),
                    space_id: Some(space_id),
                    subject_resolver: None,
                    reservations: None,
                    unsynced_deployment: None,
                    worker_runtime: None,
                    scope,
                    model_name: "hosted-pro",
                    model_priced: true,
                    acting_user: user_id,
                    skip_when_low_budget,
                    now,
                })
                .await
            }
        };

        // 19.99999% of the Deployment credit remains: a skippable call yields,
        // and a User-visible call is still admitted on that same balance.
        assert_eq!(
            check(ProviderScope::Deployment, true).await.unwrap_err(),
            QuotaRefusal::LowBudgetSkipped
        );
        assert!(check(ProviderScope::Deployment, false).await.is_ok());

        // Exactly a fifth remaining is not yet low.
        *stub.credit.lock().unwrap() = Ok(Some(app_credit(GRANTED, GRANTED - GRANTED / 5)));
        assert!(
            check(ProviderScope::Deployment, true).await.is_ok(),
            "exactly a fifth of the credit left still admits a skippable call"
        );

        // A zero grant is an exhausted balance handled by its own rule, never
        // reported as a quiet skip.
        *stub.credit.lock().unwrap() = Ok(Some(app_credit(0, 0)));
        assert_eq!(
            check(ProviderScope::Deployment, true).await.unwrap_err(),
            QuotaRefusal::AccountCreditExhausted {
                granted_micro_usd: 0,
                spent_micro_usd: 0,
                for_owner: true,
            },
            "an ungoverned Deployment reports exhaustion, not a skip"
        );

        // A Personal Model is never admitted through Space quota at all, so the
        // skip cannot apply to it either: the call runs on the User's own key.
        *stub.credit.lock().unwrap() = Ok(Some(app_credit(GRANTED, GRANTED - 1)));
        assert!(
            check(ProviderScope::Personal, true).await.is_ok(),
            "a Personal Model never consults Space quota"
        );
    }

    #[tokio::test]
    async fn unpriced_space_model_rule_and_runnable_filter() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = Arc::new(
            neha_record_sql::store::Store::open_fast_for_test(&home)
                .await
                .unwrap(),
        );
        let user_id = Id::new();
        let now = Timestamp::now();

        let backend: &dyn neha_record_sql::store::RecordBackend = &**store;
        let check = |model_priced| {
            check_quota_allowed(QuotaCheckContext {
                store: backend,
                delegated_models: None,
                space_id: None,
                subject_resolver: None,
                reservations: None,
                unsynced_deployment: None,
                worker_runtime: None,
                scope: ProviderScope::Space,
                model_name: "custom-llm",
                model_priced,
                acting_user: user_id,
                skip_when_low_budget: false,
                now,
            })
        };

        // No limit (unlimited) -> unpriced Space Model is allowed.
        assert!(check(false).await.is_ok());

        // Finite limit ($20) -> unpriced Space Model is refused with UnpricedModelBlocked.
        store
            .set_quota_policy(&StoredQuotaPolicy {
                default_monthly_limit_micro_usd: Some(20_000_000),
                ..StoredQuotaPolicy::default()
            })
            .await
            .unwrap();
        let refusal = check(false).await.unwrap_err();
        assert_eq!(
            refusal,
            QuotaRefusal::UnpricedModelBlocked {
                model_name: "custom-llm".to_owned()
            }
        );
        assert!(refusal.message().contains("custom-llm"));
        assert!(refusal.message().contains("Free ($0)"));

        // Explicitly priced (including $0 Free) -> allowed under finite limit.
        assert!(check(true).await.is_ok());

        // Member explicitly marked Unlimited -> unpriced Space Model allowed again.
        store
            .set_member_quota(&StoredMemberQuota {
                user_id,
                mode: MemberQuotaMode::Unlimited,
                monthly_limit_micro_usd: None,
                updated_at: now.as_microseconds(),
                updated_by: user_id,
            })
            .await
            .unwrap();
        assert!(check(false).await.is_ok());

        // unpriced_space_models excludes non-tool (`tools == false`) and Personal models.
        let mut state = State::default();
        let space_provider = Id::new();
        let personal_provider = Id::new();
        state.providers.insert(
            space_provider,
            neha_record::state::ProviderView {
                id: space_provider,
                protocol: "chat_completions".to_owned(),
                base_url: "https://api.example.com/v1".to_owned(),
                vendor: Some("custom".to_owned()),
                metadata_vendor: None,
                discovery_mode: None,
                owner: None,
                scope: ProviderScope::Space,
                name: None,
                enabled: None,
            },
        );
        state.providers.insert(
            personal_provider,
            neha_record::state::ProviderView {
                id: personal_provider,
                protocol: "chat_completions".to_owned(),
                base_url: "https://personal.example.com/v1".to_owned(),
                vendor: Some("personal".to_owned()),
                metadata_vendor: None,
                discovery_mode: None,
                owner: Some(user_id),
                scope: ProviderScope::Personal,
                name: None,
                enabled: None,
            },
        );
        let mk_model = |id: Id, provider: Id, name: &str, tools: bool, scope: ProviderScope| {
            neha_record::state::ModelView {
                id,
                provider,
                name: name.to_owned(),
                context_limit: 128_000,
                max_output: 8_192,
                reads_images: false,
                thinks: false,
                tools,
                thinking: None,
                thinking_levels: Vec::new(),
                source: None,
                overrides: None,
                display_name: None,
                status: None,
                release_date: None,
                speech: None,
                metadata_unavailable: None,
                field_sources: None,
                pricing: None,
                scope,
                is_default: false,
                realtime: None,
            }
        };
        let runnable = Id::new();
        let text_only = Id::new();
        let personal = Id::new();
        state.models.insert(
            runnable,
            mk_model(
                runnable,
                space_provider,
                "runnable-unpriced",
                true,
                ProviderScope::Space,
            ),
        );
        state.models.insert(
            text_only,
            mk_model(
                text_only,
                space_provider,
                "embed-no-tools",
                false,
                ProviderScope::Space,
            ),
        );
        state.models.insert(
            personal,
            mk_model(
                personal,
                personal_provider,
                "personal-unpriced",
                true,
                ProviderScope::Personal,
            ),
        );
        let hints = unpriced_space_models(&state);
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0].model_id, runnable);
    }

    fn summary_model_row(user: Id, day: &str, cost_micro_usd: u64) -> UsageRecordRow {
        UsageRecordRow {
            id: Id::new(),
            idempotency_key: format!("run:chat:1:a0:{}", Id::new()),
            created_at: Timestamp::now().as_microseconds(),
            month_key: day[..7].to_owned(),
            day_key: day.to_owned(),
            acting_user_id: user,
            bot_id: None,
            bot_name: None,
            run_id: None,
            call_kind: UsageCallKind::Chat,
            provider_scope: ProviderScope::Space,
            provider_id: Id::new(),
            provider_name: "Space".to_owned(),
            model_name: "model".to_owned(),
            usage: Usage {
                uncached_input: 1_000,
                output: 500,
                ..Usage::default()
            },
            cost_micro_usd,
            cache_savings_micro_usd: 0,
            pricing_status: PricingStatus::Priced,
            deployment_synced: true,
        }
    }

    fn summary_compute_row(
        owner: Id,
        computer: Id,
        day: &str,
        session: &str,
        seconds: u64,
        cost_micro_usd: u64,
    ) -> ComputeUsageRecordRow {
        ComputeUsageRecordRow {
            id: Id::new(),
            idempotency_key: format!("compute:space:{session}:0"),
            created_at: Timestamp::now().as_microseconds(),
            month_key: day[..7].to_owned(),
            day_key: day.to_owned(),
            owner_user_id: owner,
            computer_id: computer,
            computer_name: "Default Computer".to_owned(),
            is_default: true,
            session_id: session.to_owned(),
            slice_index: 0,
            duration_seconds: seconds,
            billing_scope: ComputeBillingScope::Space,
            rate_micro_usd_per_hour: 60_000,
            cost_micro_usd,
            deployment_synced: true,
        }
    }

    fn provider_fixture(id: Id, name: &str, owner: Option<Id>) -> neha_record::state::ProviderView {
        neha_record::state::ProviderView {
            id,
            protocol: "chat_completions".to_owned(),
            base_url: "https://example.invalid/v1".to_owned(),
            vendor: None,
            metadata_vendor: None,
            discovery_mode: None,
            owner,
            scope: if owner.is_some() {
                ProviderScope::Personal
            } else {
                ProviderScope::Space
            },
            name: Some(name.to_owned()),
            enabled: None,
        }
    }

    fn model_row(
        user: Id,
        day: &str,
        provider_scope: ProviderScope,
        provider_id: Id,
        provider_name: &str,
        cost_micro_usd: u64,
    ) -> UsageRecordRow {
        let mut row = summary_model_row(user, day, cost_micro_usd);
        row.provider_scope = provider_scope;
        row.provider_id = provider_id;
        row.provider_name = provider_name.to_owned();
        row.model_name = "shared-model".to_owned();
        row
    }

    fn space_row(user: Id, day: &str, provider: Id, name: &str, cost: u64) -> UsageRecordRow {
        model_row(user, day, ProviderScope::Space, provider, name, cost)
    }

    #[test]
    fn usage_summary_splits_sources_and_withholds_hidden_ids() {
        let now = Timestamp::now();
        let day = now.date();
        let [
            user,
            other_user,
            renamed,
            twin,
            deleted,
            deployment,
            personal,
            other_personal,
        ] = std::array::from_fn(|_| Id::new());
        let mut state = State::default();
        state
            .providers
            .insert(renamed, provider_fixture(renamed, "Twin", None));
        state
            .providers
            .insert(twin, provider_fixture(twin, "Twin", None));
        state
            .providers
            .insert(personal, provider_fixture(personal, "Mine", Some(user)));
        state.providers.insert(
            other_personal,
            provider_fixture(other_personal, "Theirs", Some(other_user)),
        );
        // One Provider was renamed from "Twin (old)" while another now carries
        // that name; their equal costs tie the sort. The deleted row keeps a
        // snapshot written before labels were credential-free.
        let rows = vec![
            space_row(user, &day, renamed, "Twin (old)", 50),
            space_row(user, &day, twin, "Twin", 700),
            space_row(user, &day, renamed, "Twin", 700),
            space_row(
                user,
                &day,
                deleted,
                "https://user:s3cret@deleted.invalid/v1?token=abc",
                200,
            ),
            model_row(
                user,
                &day,
                ProviderScope::Deployment,
                deployment,
                "deployment.invalid",
                300,
            ),
            model_row(user, &day, ProviderScope::Personal, personal, "Mine", 400),
            model_row(
                user,
                &day,
                ProviderScope::Personal,
                other_personal,
                "Theirs",
                600,
            ),
        ];

        let me = aggregate_usage_summary(
            UsageQueryScope::Me,
            UsagePeriod::Month,
            UsageKindFilter::All,
            user,
            &rows,
            &[],
            &state,
            &[provider_fixture(deployment, "Hosted", None)],
            &StoredQuotaPolicy::default(),
            &[],
            &HashMap::new(),
            None,
            None,
            ComputePolicy::free(),
            now,
        );
        assert_eq!((me.call_count, me.total_cost_micro_usd), (7, 2_950));
        assert_eq!(me.by_model.len(), 7);
        let tied: Vec<_> = me
            .by_model
            .iter()
            .take(2)
            .map(|row| row.provider_id)
            .collect();
        assert!(tied[0] < tied[1], "a tie orders by the real Provider id");
        let renamed_rows: Vec<_> = me
            .by_model
            .iter()
            .filter(|row| row.provider_id == Some(renamed))
            .collect();
        assert_eq!(renamed_rows.len(), 2);
        assert!(
            renamed_rows
                .iter()
                .any(|row| row.provider_name == "Twin (old)" && row.cost_micro_usd == 50)
        );
        assert!(
            renamed_rows
                .iter()
                .any(|row| row.provider_name == "Twin" && row.cost_micro_usd == 700)
        );
        assert_eq!(
            me.by_model
                .iter()
                .find(|row| row.provider_id == Some(twin))
                .map(|row| row.cost_micro_usd),
            Some(700),
            "the other Twin keeps only its own amount, never the old label's"
        );
        let row = |name: &str| {
            me.by_model
                .iter()
                .find(|row| row.provider_name == name)
                .expect("a by_model row for the snapshot label")
        };
        for (name, id) in [
            ("deployment.invalid", Some(deployment)),
            ("Mine", Some(personal)),
            ("deleted.invalid", None),
            ("Theirs", None),
        ] {
            assert_eq!(row(name).provider_id, id, "{name}");
        }
        assert_eq!(row("deleted.invalid").cost_micro_usd, 200);
        let hosted = rows
            .iter()
            .find(|r| r.provider_scope == ProviderScope::Deployment)
            .unwrap();
        assert_eq!(visible_provider_id(hosted, user, &state, &[]), None);
        assert_eq!(
            [
                safe_provider_label("https://user:s3cret@api.example.invalid/v1?token=abc"),
                safe_provider_label("gateway:8080/v1?api_key=SECRET"),
                safe_provider_label("[::1]:8080/v1?key=SECRET"),
                safe_provider_label("//internal_api/v1?key=SECRET"),
                safe_provider_label("gateway?token=SECRET"),
                safe_provider_label("https://bad address/?key=SECRET"),
            ],
            [
                "api.example.invalid",
                "gateway:8080",
                "[::1]:8080",
                "internal_api",
                "gateway",
                "Provider"
            ]
        );
        for name in ["AC/DC", "North / South", "What? Models"] {
            assert_eq!(safe_provider_label(name), name);
        }
        assert_eq!(safe_provider_label("gateway/token-secret"), "gateway");
        let mut unnamed = provider_fixture(Id::new(), "unused", None);
        unnamed.name = None;
        unnamed.base_url = "https://user:s3cret@api.example.invalid/v1?token=abc".to_owned();
        assert_eq!(provider_label(&unnamed), "api.example.invalid");
    }

    #[test]
    fn usage_summary_splits_compute_and_applies_the_kind_filter() {
        let now = Timestamp::now();
        let day = now.date();
        let user = Id::new();
        let computer = Id::new();
        let model_rows = vec![summary_model_row(user, &day, 1_000)];
        let compute_rows = vec![
            summary_compute_row(user, computer, &day, "session-a", 30, 500),
            summary_compute_row(user, computer, &day, "session-a", 60, 250),
            summary_compute_row(user, computer, &day, "session-b", 10, 0),
        ];
        let policy = StoredQuotaPolicy::default();
        let month = HashMap::from([(user, 1_750)]);
        let compute_policy = ComputePolicy {
            rate_micro_usd_per_hour: 60_000,
            paused: false,
        };
        let aggregate = |kind: UsageKindFilter, scope: UsageQueryScope| {
            aggregate_usage_summary(
                scope,
                UsagePeriod::Month,
                kind,
                user,
                &model_rows,
                &compute_rows,
                &State::default(),
                &[],
                &policy,
                &[],
                &month,
                None,
                None,
                compute_policy,
                now,
            )
        };

        let all = aggregate(UsageKindFilter::All, UsageQueryScope::Me);
        assert_eq!(all.model_cost_micro_usd, 1_000);
        assert_eq!(all.compute_cost_micro_usd, 750);
        assert_eq!(all.compute_seconds, 100);
        assert_eq!(all.compute_sessions, 2);
        assert_eq!(all.total_cost_micro_usd, 1_750);
        assert_eq!(all.model_cost_micro_usd + all.compute_cost_micro_usd, 1_750);
        assert_eq!(all.compute_rate_micro_usd_per_hour, 60_000);
        assert!(!all.hosted_compute_paused);
        assert_eq!(all.by_computer.len(), 1);
        assert!(all.by_computer[0].deleted);
        assert_eq!(all.by_computer[0].computer_id, None);
        assert_eq!(all.by_computer[0].computer_name, "Default Computer");
        assert_eq!(all.by_computer[0].sessions, 2);
        assert_eq!(all.by_computer[0].seconds, 100);
        assert_eq!(all.by_computer[0].cost_micro_usd, 750);
        assert_eq!(all.daily.len(), 1);
        assert_eq!(all.daily[0].cost_micro_usd, 1_750);
        assert_eq!(all.daily[0].compute_cost_micro_usd, 750);
        assert_eq!(all.daily[0].compute_seconds, 100);

        let model_only = aggregate(UsageKindFilter::Model, UsageQueryScope::Me);
        assert_eq!(model_only.total_cost_micro_usd, 1_000);
        assert_eq!(model_only.compute_cost_micro_usd, 0);
        assert_eq!(model_only.compute_seconds, 0);
        assert_eq!(model_only.compute_sessions, 0);
        assert!(model_only.by_computer.is_empty());
        assert_eq!(model_only.daily[0].compute_cost_micro_usd, 0);
        // The rate and pause state are always reported.
        assert_eq!(model_only.compute_rate_micro_usd_per_hour, 60_000);

        let compute_only = aggregate(UsageKindFilter::Compute, UsageQueryScope::Me);
        assert_eq!(compute_only.total_cost_micro_usd, 750);
        assert_eq!(compute_only.model_cost_micro_usd, 0);
        assert_eq!(compute_only.usage, Usage::default());
        assert_eq!(compute_only.call_count, 0);
        assert_eq!(compute_only.run_count, 0);
        assert!(compute_only.by_model.is_empty());
        assert!(compute_only.by_bot.is_empty());
        assert!(compute_only.by_origin.is_empty());
        assert_eq!(compute_only.by_computer.len(), 1);
    }

    #[test]
    fn space_usage_member_rows_report_compute_by_owner() {
        let now = Timestamp::now();
        let day = now.date();
        let user = Id::new();
        let computer = Id::new();
        let mut state = State::default();
        state.users.insert(
            user,
            neha_record::state::UserView {
                id: user,
                display_name: "Ada".to_owned(),
                role: Role::Owner,
                authenticator: false,
            },
        );
        let model_rows = vec![summary_model_row(user, &day, 400)];
        let compute_rows = vec![
            summary_compute_row(user, computer, &day, "session-a", 20, 100),
            summary_compute_row(user, computer, &day, "session-b", 40, 200),
        ];
        let month = HashMap::from([(user, 700)]);
        let summary = aggregate_usage_summary(
            UsageQueryScope::Space,
            UsagePeriod::Month,
            UsageKindFilter::All,
            user,
            &model_rows,
            &compute_rows,
            &state,
            &[],
            &StoredQuotaPolicy::default(),
            &[],
            &month,
            None,
            None,
            ComputePolicy::free(),
            now,
        );
        assert_eq!(summary.by_member.len(), 1);
        let member = &summary.by_member[0];
        assert_eq!(member.month_spent_micro_usd, 700);
        assert_eq!(member.compute_cost_micro_usd, 300);
        assert_eq!(member.compute_seconds, 60);
        assert_eq!(member.compute_sessions, 2);
        assert_eq!(member.period_spent_micro_usd, 700);
    }

    #[tokio::test]
    async fn usage_meter_and_reconciliation_wake_worker_runtime_directly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = Home::open(dir.path()).expect("open home");
        let store = Arc::new(
            neha_record_sql::store::Store::open_fast_for_test(&home)
                .await
                .expect("sqlite store"),
        );
        let clock: Arc<dyn neha_record::clock::Clock> = Arc::new(neha_space::clock::SystemClock);
        let worker = WorkerRuntime::new(WorkerConfig::for_test(
            "http://127.0.0.1:9",
            "secret",
            false,
            std::time::Duration::from_secs(60),
        ))
        .expect("worker runtime");
        let space_id = Id::new();
        let user_id = Id::new();
        let pricing = ModelPricing {
            input: 1_000_000,
            output: 1_000_000,
            ..ModelPricing::free()
        };
        let call_usage = Usage {
            uncached_input: 1_000,
            ..Usage::default()
        };

        // Space-scoped Model calls wake only the acting owner on the attached WorkerRuntime.
        let space_meter = RunUsageMeter::new(
            store.backend(),
            Arc::clone(&clock),
            None,
            None,
            user_id,
            Id::new(),
            "Bot".to_owned(),
            Id::new(),
            UsageCallKind::Chat,
            ProviderScope::Space,
            Id::new(),
            "Space Provider".to_owned(),
            Id::new(),
            "space-model".to_owned(),
            Some(pricing.clone()),
        )
        .with_billing_notifier(billing_notifier_weak(&worker));
        space_meter.record_attempt(0, call_usage, None).await;
        let recheck = take_billing_recheck(&worker);
        assert!(!recheck.all);
        assert_eq!(recheck.owners, HashSet::from([user_id]));

        // Compaction and review meters inherit the weak WorkerRuntime handle.
        space_meter
            .for_compaction()
            .record_attempt(0, call_usage, None)
            .await;
        assert_eq!(
            take_billing_recheck(&worker).owners,
            HashSet::from([user_id])
        );
        space_meter
            .for_review(
                ProviderScope::Space,
                Id::new(),
                "Review Provider".to_owned(),
                Id::new(),
                "review-model".to_owned(),
                Some(pricing.clone()),
            )
            .record_attempt(0, call_usage, None)
            .await;
        assert_eq!(
            take_billing_recheck(&worker).owners,
            HashSet::from([user_id])
        );

        // Deployment-scoped calls and deferred debit replays wake every running Computer.
        let stub = Arc::new(StubDelegatedModels {
            credit: Mutex::new(Ok(Some(app_credit(1_000_000, 0)))),
            credit_after_compute_debit: Mutex::new(None),
            compute_policy: Mutex::new(ComputePolicy::free()),
            debit_ok: Mutex::new(true),
            catalog: Mutex::new(neha_space::seam::DeploymentModelCatalog::default()),
            recorded_debits: Mutex::new(Vec::new()),
            recorded_compute_debits: Mutex::new(Vec::new()),
        });
        let delegated: Arc<dyn DelegatedModels> = stub.clone();
        let deployment_meter = RunUsageMeter::new(
            store.backend(),
            clock,
            Some(Arc::clone(&delegated)),
            Some(space_id),
            user_id,
            Id::new(),
            "Bot".to_owned(),
            Id::new(),
            UsageCallKind::Chat,
            ProviderScope::Deployment,
            Id::new(),
            "Hosted".to_owned(),
            Id::new(),
            "hosted-model".to_owned(),
            Some(pricing),
        )
        .with_billing_notifier(billing_notifier_weak(&worker));
        deployment_meter.record_attempt(0, call_usage, None).await;
        assert_eq!(
            take_billing_recheck(&worker).owners,
            HashSet::from([user_id])
        );

        // Deferred debits still wake on local persistence, and replay wakes again on sync.
        *stub.debit_ok.lock().unwrap() = false;
        deployment_meter.record_attempt(1, call_usage, None).await;
        assert_eq!(
            take_billing_recheck(&worker).owners,
            HashSet::from([user_id])
        );

        *stub.debit_ok.lock().unwrap() = true;
        {
            let notifier: Arc<dyn neha_record::billing::BillingNotifier> = worker.clone();
            reconcile_unsynced_deployment_usage(
                store.backend().as_ref(),
                &delegated,
                space_id,
                None,
                Some(notifier.as_ref()),
                None,
            )
            .await;
        }
        assert_eq!(
            take_billing_recheck(&worker).owners,
            HashSet::from([user_id])
        );

        // Dropping the WorkerRuntime leaves the weak handle inert.
        drop(worker);
        deployment_meter.record_attempt(2, call_usage, None).await;
    }

    #[tokio::test]
    async fn check_compute_allowed_enforces_precedence_across_all_policy_states() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = Arc::new(
            neha_record_sql::store::Store::open_fast_for_test(&home)
                .await
                .unwrap(),
        );
        let space_id = Id::new();
        let owner = Id::new();
        let now = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
        let day = now.date();
        // Record $0.05 spent for `owner`, then toggle default monthly limit between
        // $0.05 (exhausted) and $1.00 (within limit).
        store
            .record_usage(&summary_model_row(owner, &day, 50_000))
            .await
            .unwrap();

        for paused in [false, true] {
            for suspended in [false, true] {
                for free_rate in [false, true] {
                    for owner_exhausted in [false, true] {
                        for credit_exhausted in [false, true] {
                            let limit = if owner_exhausted { 50_000 } else { 1_000_000 };
                            store
                                .set_quota_policy(&StoredQuotaPolicy {
                                    default_monthly_limit_micro_usd: Some(limit),
                                    ..StoredQuotaPolicy::default()
                                })
                                .await
                                .unwrap();
                            let rate = if free_rate { 0 } else { 60_000 };
                            let credit = build_credit_summary(
                                100_000,
                                if credit_exhausted { 100_000 } else { 10_000 },
                                suspended,
                                false,
                            );
                            let stub: Arc<dyn DelegatedModels> = Arc::new(StubDelegatedModels {
                                credit: Mutex::new(Ok(Some(credit))),
                                credit_after_compute_debit: Mutex::new(None),
                                compute_policy: Mutex::new(ComputePolicy {
                                    rate_micro_usd_per_hour: rate,
                                    paused,
                                }),
                                debit_ok: Mutex::new(true),
                                catalog: Mutex::new(
                                    neha_space::seam::DeploymentModelCatalog::default(),
                                ),
                                recorded_debits: Mutex::new(Vec::new()),
                                recorded_compute_debits: Mutex::new(Vec::new()),
                            });
                            let res = check_compute_allowed(ComputeCheckContext {
                                store: store.backend().as_ref(),
                                delegated_models: Some(&stub),
                                space_id: Some(space_id),
                                subject_resolver: None,
                                owner,
                                acting_user: owner,
                                now,
                                fixed_policy: ComputePolicy::free(),
                                pricing: None,
                                worker_runtime: None,
                                unsynced_deployment: None,
                            })
                            .await;
                            let case = format!(
                                "multi-space paused={paused} suspended={suspended} free={free_rate} owner_exhausted={owner_exhausted} credit_exhausted={credit_exhausted}"
                            );
                            if paused {
                                assert_eq!(res, Err(ComputeRefusal::Paused), "{case}");
                            } else if free_rate {
                                if suspended {
                                    assert_eq!(
                                        res,
                                        Err(ComputeRefusal::AccountSuspended { for_owner: true }),
                                        "{case}"
                                    );
                                } else {
                                    assert_eq!(res, Ok(()), "{case}");
                                }
                            } else if suspended {
                                assert_eq!(
                                    res,
                                    Err(ComputeRefusal::AccountSuspended { for_owner: true }),
                                    "{case}"
                                );
                            } else if credit_exhausted {
                                assert!(
                                    matches!(
                                        res,
                                        Err(ComputeRefusal::AccountCreditExhausted { .. })
                                    ),
                                    "{case}: {res:?}"
                                );
                            } else {
                                // Multi-Space Hosted Compute bills Account credit, never Space Member monthly limit.
                                assert_eq!(res, Ok(()), "{case}");
                            }
                        }
                    }
                }
            }
        }
    }
}

mod proptests {
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex};

    use neha::id::Id;
    use neha::time::Timestamp;
    use neha::usage::{
        ModelPricing, PricingStatus, ProviderScope, RealtimePricing, RealtimeUsage, Usage,
        UsageCallKind,
    };
    use neha_record::billing::{CallEstimate, QuotaReservations, RunUsageMeter};
    use neha_space::home::Home;
    use neha_space::seam::DelegatedModels;
    use proptest::prelude::*;
    use proptest::test_runner::RngSeed;

    use super::tests::StubDelegatedModels;
    use super::{
        ComputePolicy, MemberQuotaMode, StoredMemberQuota, StoredQuotaPolicy, build_credit_summary,
        resolve_member_quota_status,
    };

    fn config() -> ProptestConfig {
        ProptestConfig {
            cases: 128,
            failure_persistence: None,
            rng_seed: RngSeed::Fixed(0x4e65_6861_003c),
            ..ProptestConfig::default()
        }
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn resolve_member_quota_status_obeys_mode_and_threshold_invariants(
            default_limit in prop::option::of(0_u64..=50_000_000),
            override_kind in 0_u8..=3,
            custom_limit in prop::option::of(0_u64..=50_000_000),
            spent in 0_u64..=60_000_000,
        ) {
            let now = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
            let policy = StoredQuotaPolicy {
                default_monthly_limit_micro_usd: default_limit,
                ..StoredQuotaPolicy::default()
            };
            let override_row = match override_kind {
                0 => None,
                1 => Some(StoredMemberQuota {
                    user_id: Id::new(),
                    mode: MemberQuotaMode::Unlimited,
                    monthly_limit_micro_usd: custom_limit,
                    updated_at: 0,
                    updated_by: Id::new(),
                }),
                2 => Some(StoredMemberQuota {
                    user_id: Id::new(),
                    mode: MemberQuotaMode::Custom,
                    monthly_limit_micro_usd: custom_limit,
                    updated_at: 0,
                    updated_by: Id::new(),
                }),
                _ => Some(StoredMemberQuota {
                    user_id: Id::new(),
                    mode: MemberQuotaMode::Default,
                    monthly_limit_micro_usd: custom_limit,
                    updated_at: 0,
                    updated_by: Id::new(),
                }),
            };
            let status = resolve_member_quota_status(now, &policy, override_row.as_ref(), spent);

            // Exhausted and low_quota are strictly disjoint.
            prop_assert!(!(status.exhausted && status.low_quota));

            match override_kind {
                1 => {
                    prop_assert_eq!(status.mode, MemberQuotaMode::Unlimited);
                    prop_assert_eq!(status.limit_micro_usd, None);
                    prop_assert!(!status.exhausted);
                    prop_assert!(!status.low_quota);
                }
                2 => {
                    let lim = custom_limit.unwrap_or(0);
                    prop_assert_eq!(status.mode, MemberQuotaMode::Custom);
                    prop_assert_eq!(status.limit_micro_usd, Some(lim));
                    prop_assert_eq!(status.exhausted, spent >= lim);
                }
                _ => {
                    prop_assert_eq!(status.mode, MemberQuotaMode::Default);
                    prop_assert_eq!(status.limit_micro_usd, default_limit);
                    prop_assert_eq!(status.exhausted, default_limit.is_some_and(|l| spent >= l));
                }
            }

            if let Some(lim) = status.limit_micro_usd {
                if !status.exhausted && lim > 0 {
                    let remaining = lim - spent;
                    prop_assert_eq!(
                        status.low_quota,
                        u128::from(remaining) * 5 < u128::from(lim)
                    );
                } else {
                    prop_assert!(!status.low_quota);
                }
            }
        }
    }

    #[tokio::test]
    async fn speech_meter_records_every_attempt_and_bills_input_characters() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = Home::open(dir.path()).expect("open home");
        let store = Arc::new(
            neha_record_sql::store::Store::open_fast_for_test(&home)
                .await
                .expect("sqlite store"),
        );
        let clock: Arc<dyn neha_record::clock::Clock> = Arc::new(neha_space::clock::SystemClock);
        let user_id = Id::new();
        let bot_id = Id::new();
        let provider_id = Id::new();
        let model_id = Id::new();

        // A zero-usage, unpriced attempt still writes a Speech ledger row.
        RunUsageMeter::speech(
            store.backend(),
            Arc::clone(&clock),
            None,
            None,
            user_id,
            ProviderScope::Space,
            provider_id,
            "Space Provider".to_owned(),
            model_id,
            "tts-1".to_owned(),
            None,
        )
        .record_speech_attempt(0, 4_096, Usage::default(), None)
        .await;

        // Character pricing: $15 per 1M input characters, attributed to the
        // Bot whose reply was read aloud.
        let pricing = ModelPricing {
            input: 0,
            output: 0,
            cache_read: None,
            cache_write: None,
            reasoning: None,
            context_over_200k: None,
            audio_input_per_minute: None,
            tts_per_million_chars: Some(15_000_000),

            web_search_per_1k: None,
            realtime: None,
        };
        let metered = RunUsageMeter::speech(
            store.backend(),
            Arc::clone(&clock),
            None,
            None,
            user_id,
            ProviderScope::Space,
            provider_id,
            "Space Provider".to_owned(),
            model_id,
            "tts-1".to_owned(),
            Some(pricing.clone()),
        )
        .with_bot(bot_id, "Ada".to_owned());
        // 4,096 characters at $15 per million.
        metered
            .record_speech_attempt(0, 4_096, Usage::default(), None)
            .await;
        // A Space Provider's reported exact cost wins over the rate table.
        metered
            .record_speech_attempt(1, 4_096, Usage::default(), Some(42_000))
            .await;
        // An empty text costs nothing but still leaves a row.
        metered
            .record_speech_attempt(2, 0, Usage::default(), None)
            .await;

        // A Deployment attempt ignores the reported cost and bills tokens
        // plus characters from the Operator's pricing, then debits the
        // Control Plane.
        let space_id = Id::new();
        let stub = Arc::new(StubDelegatedModels {
            credit: Mutex::new(Ok(Some(build_credit_summary(100_000_000, 0, false, false)))),
            credit_after_compute_debit: Mutex::new(None),
            compute_policy: Mutex::new(ComputePolicy::free()),
            debit_ok: Mutex::new(true),
            catalog: Mutex::new(neha_space::seam::DeploymentModelCatalog::default()),
            recorded_debits: Mutex::new(Vec::new()),
            recorded_compute_debits: Mutex::new(Vec::new()),
        });
        let delegated: Arc<dyn DelegatedModels> = stub.clone();
        let deployment = RunUsageMeter::speech(
            store.backend(),
            Arc::clone(&clock),
            Some(delegated),
            Some(space_id),
            user_id,
            ProviderScope::Deployment,
            provider_id,
            "Hosted".to_owned(),
            model_id,
            "gpt-4o-mini-tts".to_owned(),
            Some(ModelPricing {
                input: 600_000,
                output: 12_000_000,
                tts_per_million_chars: Some(16_000_000),
                ..pricing
            }),
        );
        deployment
            .record_speech_attempt(
                0,
                4_096,
                Usage {
                    uncached_input: 1_000_000,
                    output: 500_000,
                    ..Usage::default()
                },
                Some(999_999),
            )
            .await;

        let rows = store
            .usage_records(Some(user_id), None, false)
            .await
            .expect("read usage_records");
        assert_eq!(rows.len(), 5, "every attempt must persist a row");
        assert!(
            rows.iter()
                .all(|row| row.call_kind == UsageCallKind::Speech),
            "the speech kind reaches the ledger: {:?}",
            rows.iter().map(|row| row.call_kind).collect::<Vec<_>>()
        );
        assert!(
            rows.iter().all(|row| row.run_id.is_none()),
            "a speech call runs outside a Run"
        );

        let unpriced_row = rows
            .iter()
            .find(|row| row.pricing_status == PricingStatus::Unpriced)
            .expect("zero-usage attempt row");
        assert_eq!(unpriced_row.usage, Usage::default());
        assert_eq!(unpriced_row.cost_micro_usd, 0);
        assert_eq!(unpriced_row.acting_user_id, user_id);
        assert_eq!(unpriced_row.bot_id, None);
        assert_eq!(unpriced_row.model_name, "tts-1");
        assert!(
            unpriced_row.idempotency_key.starts_with("assist:speech:"),
            "{}",
            unpriced_row.idempotency_key
        );
        assert!(unpriced_row.deployment_synced);

        let attributed: Vec<_> = rows
            .iter()
            .filter(|row| row.bot_id == Some(bot_id))
            .collect();
        assert_eq!(
            attributed.len(),
            3,
            "every attributed attempt names the Bot"
        );
        assert!(
            attributed
                .iter()
                .all(|row| row.bot_name.as_deref() == Some("Ada"))
        );
        let characters = attributed
            .iter()
            .find(|row| row.cost_micro_usd == 61_440 && row.pricing_status == PricingStatus::Priced)
            .expect("character-priced row");
        assert_eq!(
            characters.usage,
            Usage::default(),
            "no tokens were reported"
        );
        let reported = attributed
            .iter()
            .find(|row| row.pricing_status == PricingStatus::Reported)
            .expect("reported row");
        assert_eq!(reported.cost_micro_usd, 42_000);
        let empty = attributed
            .iter()
            .find(|row| row.pricing_status == PricingStatus::Priced && row.cost_micro_usd == 0)
            .expect("empty-text row");
        assert_ne!(empty.id, characters.id);
        assert_eq!(
            attributed
                .iter()
                .map(|row| row.idempotency_key.as_str())
                .collect::<HashSet<_>>()
                .len(),
            3
        );

        let deployment_row = rows
            .iter()
            .find(|row| row.provider_scope == ProviderScope::Deployment)
            .expect("deployment row");
        // $0.60 input + $6.00 output + $0.065536 for the text.
        assert_eq!(deployment_row.cost_micro_usd, 6_665_536);
        assert_eq!(deployment_row.pricing_status, PricingStatus::Priced);
        assert!(deployment_row.deployment_synced);
        let debits = stub.recorded_debits.lock().unwrap();
        assert_eq!(debits.len(), 1);
        assert_eq!(debits[0].space_id, space_id);
        assert_eq!(debits[0].cost_micro_usd, 6_665_536);
        assert_eq!(debits[0].model_name, "gpt-4o-mini-tts");
    }

    #[tokio::test]
    async fn transcription_meter_records_every_attempt_and_bills_audio() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = Home::open(dir.path()).expect("open home");
        let store = Arc::new(
            neha_record_sql::store::Store::open_fast_for_test(&home)
                .await
                .expect("sqlite store"),
        );
        let clock: Arc<dyn neha_record::clock::Clock> = Arc::new(neha_space::clock::SystemClock);
        let user_id = Id::new();
        let provider_id = Id::new();
        let model_id = Id::new();

        // A zero-usage, unpriced attempt still writes a Transcribe ledger row.
        let unpriced = RunUsageMeter::transcribe(
            store.backend(),
            Arc::clone(&clock),
            None,
            None,
            user_id,
            ProviderScope::Space,
            provider_id,
            "Space Provider".to_owned(),
            model_id,
            "whisper-1".to_owned(),
            None,
        );
        unpriced
            .record_transcription_attempt(0, Usage::default(), 0, None)
            .await;

        // Token plus audio duration pricing: $1.00 input + $1.00 output +
        // $0.006 for one minute of audio.
        let pricing = ModelPricing {
            input: 1_000_000,
            output: 2_000_000,
            cache_read: None,
            cache_write: None,
            reasoning: None,
            context_over_200k: None,
            audio_input_per_minute: Some(6_000),
            tts_per_million_chars: None,

            web_search_per_1k: None,
            realtime: None,
        };
        let metered = RunUsageMeter::transcribe(
            store.backend(),
            Arc::clone(&clock),
            None,
            None,
            user_id,
            ProviderScope::Space,
            provider_id,
            "Space Provider".to_owned(),
            model_id,
            "gpt-4o-transcribe".to_owned(),
            Some(pricing),
        );
        let usage = Usage {
            uncached_input: 1_000_000,
            output: 500_000,
            ..Usage::default()
        };
        metered
            .record_transcription_attempt(0, usage, 60_000, None)
            .await;
        // A reported exact cost wins over pricing and skips the audio add-on.
        metered
            .record_transcription_attempt(1, usage, 60_000, Some(42_000))
            .await;
        // Zero usage with duration still bills the audio minute when priced.
        metered
            .record_transcription_attempt(2, Usage::default(), 60_000, None)
            .await;

        // A Deployment attempt ignores the reported cost; with no Operator
        // pricing it records a zero-cost row and still debits the Control Plane.
        let space_id = Id::new();
        let stub = Arc::new(StubDelegatedModels {
            credit: Mutex::new(Ok(Some(build_credit_summary(100_000_000, 0, false, false)))),
            credit_after_compute_debit: Mutex::new(None),
            compute_policy: Mutex::new(ComputePolicy::free()),
            debit_ok: Mutex::new(true),
            catalog: Mutex::new(neha_space::seam::DeploymentModelCatalog::default()),
            recorded_debits: Mutex::new(Vec::new()),
            recorded_compute_debits: Mutex::new(Vec::new()),
        });
        let delegated: Arc<dyn DelegatedModels> = stub.clone();
        let deployment = RunUsageMeter::transcribe(
            store.backend(),
            Arc::clone(&clock),
            Some(delegated),
            Some(space_id),
            user_id,
            ProviderScope::Deployment,
            provider_id,
            "Hosted".to_owned(),
            model_id,
            "whisper-1".to_owned(),
            None,
        );
        deployment
            .record_transcription_attempt(0, usage, 60_000, Some(999_999))
            .await;

        let rows = store
            .usage_records(Some(user_id), None, false)
            .await
            .expect("read usage_records");
        assert_eq!(rows.len(), 5, "every attempt must persist a row");

        let unpriced_row = rows
            .iter()
            .find(|row| {
                row.call_kind == UsageCallKind::Transcribe
                    && row.provider_scope == ProviderScope::Space
                    && row.pricing_status == PricingStatus::Unpriced
            })
            .expect("zero-usage attempt row");
        assert_eq!(unpriced_row.usage, Usage::default());
        assert_eq!(unpriced_row.cost_micro_usd, 0);
        assert_eq!(unpriced_row.acting_user_id, user_id);
        assert_eq!(unpriced_row.bot_id, None);
        assert_eq!(unpriced_row.run_id, None);
        assert_eq!(unpriced_row.provider_id, provider_id);
        assert_eq!(unpriced_row.provider_name, "Space Provider");
        assert_eq!(unpriced_row.model_name, "whisper-1");
        assert!(
            unpriced_row
                .idempotency_key
                .starts_with("assist:transcribe:")
        );
        assert!(unpriced_row.deployment_synced);

        let priced: Vec<_> = rows
            .iter()
            .filter(|row| row.model_name == "gpt-4o-transcribe")
            .collect();
        assert_eq!(priced.len(), 3);
        let token_audio = priced
            .iter()
            .find(|row| row.usage == usage && row.pricing_status == PricingStatus::Priced)
            .expect("token plus audio row");
        assert_eq!(token_audio.cost_micro_usd, 2_006_000);
        let reported = priced
            .iter()
            .find(|row| row.pricing_status == PricingStatus::Reported)
            .expect("reported row");
        assert_eq!(reported.cost_micro_usd, 42_000);
        let audio_only = priced
            .iter()
            .find(|row| {
                row.usage == Usage::default() && row.pricing_status == PricingStatus::Priced
            })
            .expect("audio-only row");
        assert_eq!(audio_only.cost_micro_usd, 6_000);
        assert_eq!(
            priced
                .iter()
                .map(|row| row.idempotency_key.as_str())
                .collect::<HashSet<_>>()
                .len(),
            3
        );

        let deployment_row = rows
            .iter()
            .find(|row| row.provider_scope == ProviderScope::Deployment)
            .expect("deployment row");
        assert_eq!(deployment_row.call_kind, UsageCallKind::Transcribe);
        assert_eq!(deployment_row.cost_micro_usd, 0);
        assert_eq!(deployment_row.pricing_status, PricingStatus::Unpriced);
        assert!(deployment_row.deployment_synced);
        let debits = stub.recorded_debits.lock().unwrap();
        assert_eq!(debits.len(), 1);
        assert_eq!(debits[0].space_id, space_id);
        assert_eq!(debits[0].cost_micro_usd, 0);
        assert_eq!(debits[0].model_name, "whisper-1");
    }

    #[tokio::test]
    async fn subject_resolver_error_fails_closed_on_admission_and_defers_debit_without_misbilling_or_caching_none()
     {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        use neha::billing::{QuotaRefusal, UsageMeter};
        use neha_record::billing::{
            ComputeBillingScope, ComputeCheckContext, ComputeRefusal, ComputeUsageRecordRow,
            QuotaCheckContext, SubjectResolver, build_credit_summary, check_and_reserve_quota,
            check_compute_allowed, reconcile_unsynced_compute_usage,
            reconcile_unsynced_deployment_usage,
        };
        use neha_space::clock::SystemClock;

        struct FlakySubjectResolver {
            fail: AtomicBool,
            calls: AtomicUsize,
            subject: String,
        }

        impl SubjectResolver for FlakySubjectResolver {
            fn subject_for_user(
                &self,
                _user_id: Id,
            ) -> neha_record::billing::BoxFuture<'_, Result<Option<String>, String>> {
                Box::pin(async move {
                    self.calls.fetch_add(1, Ordering::SeqCst);
                    if self.fail.load(Ordering::SeqCst) {
                        Err("simulated identity store outage".to_owned())
                    } else {
                        Ok(Some(self.subject.clone()))
                    }
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let home = Home::open(dir.path()).unwrap();
        let store = Arc::new(
            neha_record_sql::store::Store::open_fast_for_test(&home)
                .await
                .unwrap(),
        );
        let space_id = Id::new();
        let user_id = Id::new();
        let now = Timestamp::now();

        let stub = Arc::new(StubDelegatedModels {
            credit: Mutex::new(Ok(Some(build_credit_summary(10_000_000, 0, false, false)))),
            credit_after_compute_debit: Mutex::new(Some(build_credit_summary(
                10_000_000, 50_000, false, false,
            ))),
            compute_policy: Mutex::new(ComputePolicy::free()),
            debit_ok: Mutex::new(true),
            catalog: Mutex::new(neha_space::seam::DeploymentModelCatalog::default()),
            recorded_debits: Mutex::new(Vec::new()),
            recorded_compute_debits: Mutex::new(Vec::new()),
        });
        let delegated: Arc<dyn DelegatedModels> = stub.clone();
        let resolver = Arc::new(FlakySubjectResolver {
            fail: AtomicBool::new(true),
            calls: AtomicUsize::new(0),
            subject: "subj-member-a".to_owned(),
        });
        let resolver_dyn: Arc<dyn SubjectResolver> = resolver.clone();

        // 1. Free ($0) Deployment Model admission must fail closed with StoreUnavailable
        //    rather than swallowing the subject error and bypassing suspension checks.
        let model_err = check_and_reserve_quota(
            QuotaCheckContext {
                store: store.backend().as_ref(),
                delegated_models: Some(&delegated),
                space_id: Some(space_id),
                subject_resolver: Some(resolver_dyn.as_ref()),
                reservations: None,
                unsynced_deployment: None,
                worker_runtime: None,
                scope: ProviderScope::Deployment,
                model_name: "hosted-free",
                model_priced: true,
                acting_user: user_id,
                skip_when_low_budget: false,
                now,
            },
            0,
        )
        .await
        .unwrap_err();
        assert_eq!(model_err, QuotaRefusal::StoreUnavailable);

        // 2. Free ($0/hr) Deployment Hosted Compute admission must also fail closed
        //    with StoreUnavailable (no free-compute suspension bypass and safe
        //    non-drain for live Computers).
        let compute_err = check_compute_allowed(ComputeCheckContext {
            store: store.backend().as_ref(),
            delegated_models: Some(&delegated),
            subject_resolver: Some(resolver_dyn.as_ref()),
            space_id: Some(space_id),
            owner: user_id,
            acting_user: user_id,
            now,
            fixed_policy: ComputePolicy::free(),
            pricing: None,
            worker_runtime: None,
            unsynced_deployment: None,
        })
        .await
        .unwrap_err();
        assert_eq!(compute_err, ComputeRefusal::StoreUnavailable);

        // 3. Model debit via RunUsageMeter defers on subject lookup error instead of
        //    calling record_debit with `subject: None` (which would misbill Space Owner).
        let meter = RunUsageMeter::new(
            store.backend(),
            Arc::new(SystemClock),
            Some(delegated.clone()),
            Some(space_id),
            user_id,
            Id::new(),
            "Bot".to_owned(),
            Id::new(),
            UsageCallKind::Chat,
            ProviderScope::Deployment,
            Id::new(),
            "Hosted".to_owned(),
            Id::new(),
            "hosted-pro".to_owned(),
            Some(ModelPricing {
                input: 1_000_000,
                output: 1_000_000,
                cache_read: None,
                cache_write: None,
                reasoning: None,
                context_over_200k: None,
                audio_input_per_minute: None,
                tts_per_million_chars: None,
                web_search_per_1k: None,
                realtime: None,
            }),
        )
        .with_subject_resolver(resolver_dyn.clone());
        let usage = Usage {
            uncached_input: 1_000_000,
            output: 0,
            ..Usage::default()
        };
        meter.record_attempt(0, usage, None).await;
        meter.record_attempt(1, usage, None).await;
        assert!(
            stub.recorded_debits.lock().unwrap().is_empty(),
            "debits must be deferred, never sent with subject=None on lookup error"
        );
        assert_eq!(store.unsynced_deployment_usage().await.unwrap().len(), 2);

        // 4. Reconciliation during an ongoing subject outage skips both rows and
        //    does NOT cache `None` (so both rows re-query the resolver).
        let calls_before = resolver.calls.load(Ordering::SeqCst);
        reconcile_unsynced_deployment_usage(
            store.backend().as_ref(),
            &delegated,
            space_id,
            Some(resolver_dyn.as_ref()),
            None,
            None,
        )
        .await;
        assert_eq!(
            resolver.calls.load(Ordering::SeqCst) - calls_before,
            2,
            "failed subject lookup must not be cached as None"
        );
        assert!(stub.recorded_debits.lock().unwrap().is_empty());
        assert_eq!(store.unsynced_deployment_usage().await.unwrap().len(), 2);

        // Also seed an unsynced Hosted Compute row for the same user.
        let compute_row = ComputeUsageRecordRow {
            id: Id::new(),
            idempotency_key: format!("compute:{space_id}:slice:0"),
            created_at: now.as_microseconds(),
            month_key: now.utc_month_key(),
            day_key: now.date(),
            owner_user_id: user_id,
            computer_id: Id::new(),
            computer_name: "Hosted".to_owned(),
            is_default: false,
            session_id: "sess-1".to_owned(),
            slice_index: 0,
            duration_seconds: 60,
            rate_micro_usd_per_hour: 60_000,
            cost_micro_usd: 1_000,
            billing_scope: ComputeBillingScope::Deployment,
            deployment_synced: false,
        };
        store.record_compute_usage(compute_row).await.unwrap();
        reconcile_unsynced_compute_usage(
            store.backend().as_ref(),
            &delegated,
            space_id,
            Some(resolver_dyn.as_ref()),
        )
        .await;
        assert!(stub.recorded_compute_debits.lock().unwrap().is_empty());
        assert_eq!(store.unsynced_compute_usage().await.unwrap().len(), 1);

        // 5. Once the resolver recovers, both model and compute reconciliations replay
        //    every row with the real delegated subject and mark them synced.
        resolver.fail.store(false, Ordering::SeqCst);
        reconcile_unsynced_deployment_usage(
            store.backend().as_ref(),
            &delegated,
            space_id,
            Some(resolver_dyn.as_ref()),
            None,
            None,
        )
        .await;
        reconcile_unsynced_compute_usage(
            store.backend().as_ref(),
            &delegated,
            space_id,
            Some(resolver_dyn.as_ref()),
        )
        .await;
        {
            let model_debits = stub.recorded_debits.lock().unwrap();
            assert_eq!(model_debits.len(), 2);
            assert!(
                model_debits
                    .iter()
                    .all(|debit| debit.subject.as_deref() == Some("subj-member-a"))
            );
        }
        assert!(store.unsynced_deployment_usage().await.unwrap().is_empty());

        {
            let compute_debits = stub.recorded_compute_debits.lock().unwrap();
            assert_eq!(compute_debits.len(), 1);
            assert_eq!(compute_debits[0].subject.as_deref(), Some("subj-member-a"));
        }
        assert!(store.unsynced_compute_usage().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn realtime_meter_records_every_response_at_realtime_rates() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = Home::open(dir.path()).expect("open home");
        let store = Arc::new(
            neha_record_sql::store::Store::open_fast_for_test(&home)
                .await
                .expect("sqlite store"),
        );
        let clock: Arc<dyn neha_record::clock::Clock> = Arc::new(neha_space::clock::SystemClock);
        let user_id = Id::new();
        let bot_id = Id::new();
        let provider_id = Id::new();
        let model_id = Id::new();
        let pricing = ModelPricing {
            realtime: Some(Box::new(RealtimePricing {
                text_input_per_million: 4_000_000,
                text_output_per_million: 16_000_000,
                audio_input_per_million: 32_000_000,
                audio_output_per_million: 64_000_000,
                cached_text_input_per_million: Some(400_000),
                image_input_per_million: None,
                cached_image_input_per_million: None,
            })),
            ..ModelPricing::free()
        };
        let usage = RealtimeUsage {
            input_tokens: 1_500_000,
            output_tokens: 300_000,
            input_text_tokens: 1_000_000,
            input_audio_tokens: 500_000,
            output_text_tokens: 200_000,
            output_audio_tokens: 100_000,
            cached_input_tokens: 250_000,
            image_input_tokens: 0,
            cached_text_input_tokens: 250_000,
            cached_audio_input_tokens: 0,
            cached_image_input_tokens: 0,
        };
        let meter = RunUsageMeter::realtime(
            store.backend(),
            Arc::clone(&clock),
            None,
            None,
            user_id,
            ProviderScope::Space,
            provider_id,
            "Space Provider".to_owned(),
            model_id,
            "gpt-realtime".to_owned(),
            Some(pricing),
        )
        .with_bot(bot_id, "Ada".to_owned());
        meter.record_realtime_attempt(0, usage, None).await;
        meter.record_realtime_attempt(1, usage, Some(42_000)).await;
        meter
            .record_realtime_attempt(2, RealtimeUsage::default(), None)
            .await;

        let rows = store
            .usage_records(Some(user_id), None, false)
            .await
            .expect("read usage_records");
        assert_eq!(rows.len(), 3, "each response writes its own row");
        assert!(rows.iter().all(|row| row.call_kind == UsageCallKind::Speech
            && row.run_id.is_none()
            && row.bot_id == Some(bot_id)
            && row.bot_name.as_deref() == Some("Ada")
            && row.model_name == "gpt-realtime"));
        assert_eq!(rows[0].usage, usage.to_usage());
        assert_eq!(rows[0].cost_micro_usd, 28_700_000);
        assert_eq!(rows[0].pricing_status, PricingStatus::Priced);
        assert_eq!(rows[1].cost_micro_usd, 42_000);
        assert_eq!(rows[1].pricing_status, PricingStatus::Reported);
        assert_eq!(rows[2].usage, Usage::default());
        assert_eq!(rows[2].cost_micro_usd, 0);
    }

    #[tokio::test]
    async fn realtime_renewal_rereads_settled_spend_and_keeps_the_old_hold_on_refusal() {
        use neha::billing::UsageMeter as _;

        let dir = tempfile::tempdir().expect("tempdir");
        let home = Home::open(dir.path()).expect("open home");
        let store = Arc::new(
            neha_record_sql::store::Store::open_fast_for_test(&home)
                .await
                .expect("sqlite store"),
        );
        let clock: Arc<dyn neha_record::clock::Clock> = Arc::new(neha_space::clock::SystemClock);
        let reservations = Arc::new(QuotaReservations::default());
        let user_id = Id::new();
        let provider_id = Id::new();
        let model_id = Id::new();
        store
            .set_quota_policy(&StoredQuotaPolicy {
                default_monthly_limit_micro_usd: Some(200_000),
                ..StoredQuotaPolicy::default()
            })
            .await
            .unwrap();
        let pricing = ModelPricing {
            realtime: Some(Box::new(RealtimePricing {
                text_input_per_million: 0,
                text_output_per_million: 0,
                audio_input_per_million: 1_000_000,
                audio_output_per_million: 2_000_000,
                cached_text_input_per_million: None,
                image_input_per_million: None,
                cached_image_input_per_million: None,
            })),
            ..ModelPricing::free()
        };
        let meter = RunUsageMeter::realtime(
            store.backend(),
            Arc::clone(&clock),
            None,
            None,
            user_id,
            ProviderScope::Space,
            provider_id,
            "Space Provider".to_owned(),
            model_id,
            "gpt-realtime".to_owned(),
            Some(pricing),
        )
        .with_reservations(Arc::clone(&reservations));
        let mut guard = meter
            .begin_attempt(CallEstimate {
                audio_milliseconds: 6_000,
                max_output_tokens: 1_000,
                ..CallEstimate::default()
            })
            .await
            .expect("quota admission")
            .expect("realtime reservation guard");
        assert_eq!(guard.reserved_micro_usd(), 60 + 2_000);
        assert_eq!(reservations.member_snapshot(user_id), (60 + 2_000, 1));

        // One settled response costs $0.10 (input audio 20k * $1/M + output
        // audio 40k * $2/M), leaving only $0.10 of the $0.20 monthly limit.
        meter
            .record_realtime_attempt(
                0,
                RealtimeUsage {
                    input_tokens: 20_000,
                    output_tokens: 40_000,
                    input_audio_tokens: 20_000,
                    output_audio_tokens: 40_000,
                    ..RealtimeUsage::default()
                },
                None,
            )
            .await;

        // The old admission snapshot ($0.20 remaining) would admit this
        // renewal; the fresh read sees only $0.10 left and refuses it.
        let refused = meter
            .renew_attempt(
                &mut guard,
                CallEstimate {
                    audio_milliseconds: 60_000,
                    max_output_tokens: 80_000,
                    ..CallEstimate::default()
                },
            )
            .await
            .expect_err("fresh settled spend must refuse the renewal");
        assert!(
            refused.contains("monthly Space Model spending limit"),
            "{refused}"
        );
        assert_eq!(guard.reserved_micro_usd(), 60 + 2_000);
        assert_eq!(
            reservations.member_snapshot(user_id),
            (60 + 2_000, 1),
            "a refused renewal keeps the old hold and active count"
        );

        // Raising the fresh limit lets a smaller renewal replace the hold
        // without dropping or reacquiring the reservation.
        store
            .set_quota_policy(&StoredQuotaPolicy {
                default_monthly_limit_micro_usd: Some(400_000),
                ..StoredQuotaPolicy::default()
            })
            .await
            .unwrap();
        meter
            .renew_attempt(
                &mut guard,
                CallEstimate {
                    max_output_tokens: 5_000,
                    ..CallEstimate::default()
                },
            )
            .await
            .expect("renewal within the fresh limit");
        assert_eq!(guard.reserved_micro_usd(), 10_000);
        assert_eq!(reservations.member_snapshot(user_id), (10_000, 1));
        drop(guard);
        assert_eq!(reservations.member_snapshot(user_id), (0, 0));
    }

    #[tokio::test]
    async fn realtime_renewal_fails_closed_when_the_budget_read_fails() {
        use neha::billing::UsageMeter as _;

        let dir = tempfile::tempdir().expect("tempdir");
        let home = Home::open(dir.path()).expect("open home");
        let store = Arc::new(
            neha_record_sql::store::Store::open_fast_for_test(&home)
                .await
                .expect("sqlite store"),
        );
        let clock: Arc<dyn neha_record::clock::Clock> = Arc::new(neha_space::clock::SystemClock);
        let reservations = Arc::new(QuotaReservations::default());
        let space_id = Id::new();
        let user_id = Id::new();
        let stub = Arc::new(StubDelegatedModels {
            credit: Mutex::new(Ok(Some(build_credit_summary(1_000_000, 0, false, false)))),
            credit_after_compute_debit: Mutex::new(None),
            compute_policy: Mutex::new(ComputePolicy::free()),
            debit_ok: Mutex::new(true),
            catalog: Mutex::new(neha_space::seam::DeploymentModelCatalog::default()),
            recorded_debits: Mutex::new(Vec::new()),
            recorded_compute_debits: Mutex::new(Vec::new()),
        });
        let delegated: Arc<dyn DelegatedModels> = stub.clone();
        let pricing = ModelPricing {
            realtime: Some(Box::new(RealtimePricing {
                text_input_per_million: 0,
                text_output_per_million: 0,
                audio_input_per_million: 1_000_000,
                audio_output_per_million: 2_000_000,
                cached_text_input_per_million: None,
                image_input_per_million: None,
                cached_image_input_per_million: None,
            })),
            ..ModelPricing::free()
        };
        let meter = RunUsageMeter::realtime(
            store.backend(),
            Arc::clone(&clock),
            Some(delegated),
            Some(space_id),
            user_id,
            ProviderScope::Deployment,
            Id::new(),
            "Hosted".to_owned(),
            Id::new(),
            "gpt-realtime".to_owned(),
            Some(pricing),
        )
        .with_reservations(Arc::clone(&reservations));
        let mut guard = meter
            .begin_attempt(CallEstimate {
                audio_milliseconds: 60_000,
                max_output_tokens: 4_096,
                ..CallEstimate::default()
            })
            .await
            .expect("Deployment admission")
            .expect("Deployment reservation guard");
        let held = guard.reserved_micro_usd();
        assert_eq!(reservations.deployment_snapshot(user_id), (held, 1));

        *stub.credit.lock().unwrap() = Err("credit service unavailable".to_owned());
        let refused = meter
            .renew_attempt(
                &mut guard,
                CallEstimate {
                    audio_milliseconds: 120_000,
                    max_output_tokens: 4_096,
                    ..CallEstimate::default()
                },
            )
            .await
            .expect_err("a failed budget read must refuse the renewal");
        assert!(refused.contains("cannot verify"), "{refused}");
        assert_eq!(guard.reserved_micro_usd(), held);
        assert_eq!(
            reservations.deployment_snapshot(user_id),
            (held, 1),
            "a failed read leaves the previous hold and active count untouched"
        );
        drop(guard);
        assert_eq!(reservations.deployment_snapshot(user_id), (0, 0));
    }
}
