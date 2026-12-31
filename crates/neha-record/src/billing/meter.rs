//! The Run usage meter that prices each Model attempt, writes the usage
//! ledger rows, and debits Deployment hosted credit.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use neha::id::Id;
use neha::time::Timestamp;
use neha::usage::{
    ModelPricing, PricingStatus, ProviderScope, RealtimeUsage, Usage, UsageCallKind,
};

use super::quota::read_quota_budgets_for_renewal;
use super::{
    BillingNotifier, BoxMeterFuture, CallEstimate, DelegatedModels, DeploymentUsageDebit,
    QuotaCheckContext, QuotaRefusal, QuotaReservations, ReservationGuard, SubjectResolver,
    UnsyncedDeploymentFlag, UsageMeter, UsageRecordRow, calculate_call_billing,
    check_and_reserve_quota, estimate_call_reservation_micro_usd,
    reconcile_unsynced_deployment_usage,
};
use crate::store::RecordBackend;

/// Concrete `UsageMeter` bound to one Run, review call, compaction context, or
/// lightweight assist call.
pub struct RunUsageMeter {
    store: Arc<dyn RecordBackend>,
    clock: Arc<dyn crate::clock::Clock>,
    delegated_models: Option<Arc<dyn DelegatedModels>>,
    subject_resolver: Option<Arc<dyn SubjectResolver>>,
    space_id: Option<Id>,
    reservations: Option<Arc<QuotaReservations>>,
    unsynced_deployment: Option<Arc<UnsyncedDeploymentFlag>>,
    worker_runtime: Option<Weak<dyn BillingNotifier>>,
    acting_user_id: Id,
    bot_id: Option<Id>,
    bot_name: Option<String>,
    run_id: Option<Id>,
    call_kind: UsageCallKind,
    scope: ProviderScope,
    provider_id: Id,
    provider_name: String,
    model_id: Id,
    model_name: String,
    pricing: Option<ModelPricing>,
    /// Whether this meter's calls may be skipped quietly instead of refused
    /// once the remaining budget falls below a fifth of its limit.
    skip_when_low_budget: bool,
    /// Whether refusals from this meter are visible to other Space Members
    /// (for example in a shared Group, Board Task, Automation, or Group web
    /// search), so exact Account or Member amounts must be masked.
    shared_audience: bool,
    sequence: Arc<AtomicU64>,
}

impl RunUsageMeter {
    /// Builds a meter for one Run's Model calls.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn new(
        store: Arc<dyn RecordBackend>,
        clock: Arc<dyn crate::clock::Clock>,
        delegated_models: Option<Arc<dyn DelegatedModels>>,
        space_id: Option<Id>,
        acting_user_id: Id,
        bot_id: Id,
        bot_name: String,
        run_id: Id,
        call_kind: UsageCallKind,
        scope: ProviderScope,
        provider_id: Id,
        provider_name: String,
        model_id: Id,
        model_name: String,
        pricing: Option<ModelPricing>,
    ) -> Self {
        Self {
            store,
            clock,
            delegated_models,
            subject_resolver: None,
            space_id,
            reservations: None,
            unsynced_deployment: None,
            worker_runtime: None,
            acting_user_id,
            bot_id: Some(bot_id),
            bot_name: Some(bot_name),
            run_id: Some(run_id),
            call_kind,
            scope,
            provider_id,
            provider_name,
            model_id,
            model_name,
            pricing,
            skip_when_low_budget: false,
            shared_audience: call_kind == UsageCallKind::Group,
            sequence: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Builds a meter for one lightweight assist call outside a Run.
    ///
    /// `bot` carries the acting User's Primary Bot attribution when one exists,
    /// and the ledger row has no `run_id`. The call uses the existing
    /// `UsageCallKind::Review` kind and the same quota admission, cost
    /// calculation, and ledger row as a Run Model call.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn assist(
        store: Arc<dyn RecordBackend>,
        clock: Arc<dyn crate::clock::Clock>,
        delegated_models: Option<Arc<dyn DelegatedModels>>,
        space_id: Option<Id>,
        acting_user_id: Id,
        bot: Option<(Id, String)>,
        scope: ProviderScope,
        provider_id: Id,
        provider_name: String,
        model_id: Id,
        model_name: String,
        pricing: Option<ModelPricing>,
    ) -> Self {
        let (bot_id, bot_name) = match bot {
            Some((id, name)) => (Some(id), Some(name)),
            None => (None, None),
        };
        Self {
            store,
            clock,
            delegated_models,
            subject_resolver: None,
            space_id,
            reservations: None,
            unsynced_deployment: None,
            worker_runtime: None,
            acting_user_id,
            bot_id,
            bot_name,
            run_id: None,
            call_kind: UsageCallKind::Review,
            scope,
            provider_id,
            provider_name,
            model_id,
            model_name,
            pricing,
            skip_when_low_budget: false,
            shared_audience: false,
            sequence: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Builds a meter for one anonymous temporary chat link turn outside a Run.
    ///
    /// Usage and cost are attributed to the Bot owner and Bot under
    /// `UsageCallKind::Chat` with `run_id: None`, and `shared_audience` is
    /// enabled so exact Member or Account balances are never revealed to
    /// external visitors.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn public_temp_chat(
        store: Arc<dyn RecordBackend>,
        clock: Arc<dyn crate::clock::Clock>,
        delegated_models: Option<Arc<dyn DelegatedModels>>,
        space_id: Option<Id>,
        owner_user_id: Id,
        bot_id: Id,
        bot_name: String,
        scope: ProviderScope,
        provider_id: Id,
        provider_name: String,
        model_id: Id,
        model_name: String,
        pricing: Option<ModelPricing>,
    ) -> Self {
        Self {
            store,
            clock,
            delegated_models,
            subject_resolver: None,
            space_id,
            reservations: None,
            unsynced_deployment: None,
            worker_runtime: None,
            acting_user_id: owner_user_id,
            bot_id: Some(bot_id),
            bot_name: Some(bot_name),
            run_id: None,
            call_kind: UsageCallKind::Chat,
            scope,
            provider_id,
            provider_name,
            model_id,
            model_name,
            pricing,
            skip_when_low_budget: false,
            shared_audience: true,
            sequence: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Attaches the Space runtime's in-flight reservation tracker.
    #[must_use]
    pub fn with_reservations(mut self, reservations: Arc<QuotaReservations>) -> Self {
        self.reservations = Some(reservations);
        self
    }

    /// Attaches the Space runtime's per-Space deferred Deployment debit flag.
    #[must_use]
    pub fn with_unsynced_deployment(mut self, flag: Arc<UnsyncedDeploymentFlag>) -> Self {
        self.unsynced_deployment = Some(flag);
        self
    }

    /// Marks this meter's calls as optional, so a nearly spent budget skips
    /// them quietly instead of refusing them loudly.
    ///
    /// Only background assists ask for this: their answer is a convenience
    /// whose fallback is deterministic, so the last fifth of a Member's budget
    /// is better left to the Run the Member is waiting on.
    #[must_use]
    pub fn skipping_when_low_budget(mut self) -> Self {
        self.skip_when_low_budget = true;
        self
    }

    /// Marks whether refusals emitted by this meter may be read by other Space
    /// Members, masking exact Member/Account amounts when true.
    #[must_use]
    pub fn with_shared_audience(mut self, shared_audience: bool) -> Self {
        self.shared_audience = shared_audience;
        self
    }

    /// Attaches the Space's delegated subject resolver so Deployment Model
    /// admission and debits address the Acting User's Account on the Control Plane.
    #[must_use]
    pub fn with_subject_resolver(mut self, resolver: Arc<dyn SubjectResolver>) -> Self {
        self.subject_resolver = Some(resolver);
        self
    }

    /// Attaches this Space's Worker manager so Model debits wake running
    /// Hosted Computers directly without a global registry.
    #[must_use]
    pub fn with_billing_notifier(mut self, worker_runtime: Weak<dyn BillingNotifier>) -> Self {
        self.worker_runtime = Some(worker_runtime);
        self
    }

    fn worker_runtime(&self) -> Option<Arc<dyn BillingNotifier>> {
        self.worker_runtime.as_ref().and_then(Weak::upgrade)
    }

    fn quota_check_context<'a>(
        &'a self,
        worker: Option<&'a dyn BillingNotifier>,
        now: Timestamp,
    ) -> QuotaCheckContext<'a> {
        QuotaCheckContext {
            store: self.store.as_ref(),
            delegated_models: self.delegated_models.as_ref(),
            subject_resolver: self.subject_resolver.as_deref(),
            space_id: self.space_id,
            reservations: self.reservations.as_ref(),
            unsynced_deployment: self.unsynced_deployment.as_deref(),
            worker_runtime: worker,
            scope: self.scope,
            model_name: &self.model_name,
            model_priced: self.pricing.is_some(),
            acting_user: self.acting_user_id,
            skip_when_low_budget: self.skip_when_low_budget,
            now,
        }
    }

    fn refusal_message(&self, refusal: QuotaRefusal) -> String {
        // Any Run or tool call inside a shared Group/Board is read by other
        // Members, so the acting Member's exact Account credit and Space limit
        // amounts must stay out of its refusal.
        if self.shared_audience || self.call_kind == UsageCallKind::Group {
            refusal.privacy_safe().message()
        } else {
            refusal.message()
        }
    }

    /// Clones this meter for one Auto review call, priced as the reviewer
    /// Model and Provider rather than the Run's own.
    #[must_use]
    pub fn for_review(
        &self,
        scope: ProviderScope,
        provider_id: Id,
        provider_name: String,
        model_id: Id,
        model_name: String,
        pricing: Option<ModelPricing>,
    ) -> Arc<Self> {
        Arc::new(Self {
            store: Arc::clone(&self.store),
            clock: Arc::clone(&self.clock),
            delegated_models: self.delegated_models.clone(),
            subject_resolver: self.subject_resolver.clone(),
            space_id: self.space_id,
            reservations: self.reservations.clone(),
            unsynced_deployment: self.unsynced_deployment.clone(),
            worker_runtime: self.worker_runtime.clone(),
            acting_user_id: self.acting_user_id,
            bot_id: self.bot_id,
            bot_name: self.bot_name.clone(),
            run_id: self.run_id,
            call_kind: UsageCallKind::Review,
            scope,
            provider_id,
            provider_name,
            model_id,
            model_name,
            pricing,
            skip_when_low_budget: self.skip_when_low_budget,
            shared_audience: self.shared_audience,
            sequence: Arc::clone(&self.sequence),
        })
    }

    /// Clones this meter with `UsageCallKind::Compaction` for silent compaction calls.
    #[must_use]
    pub fn for_compaction(&self) -> Arc<Self> {
        Arc::new(self.for_model_call(UsageCallKind::Compaction))
    }

    /// Clones this meter for a background pre-compaction that must not compete
    /// with the Run the Member is waiting on.
    ///
    /// It is priced as a compaction call and skips its own calls quietly once
    /// the remaining budget reaches the low-budget threshold, so the last fifth
    /// of a budget stays available for the foreground conversation.
    #[must_use]
    pub fn for_background_compaction(&self) -> Arc<Self> {
        Arc::new(
            self.for_model_call(UsageCallKind::Compaction)
                .skipping_when_low_budget(),
        )
    }

    /// Auxiliary searches use this Run's Model tokens, not a per-search fee.
    #[must_use]
    pub fn for_web_search(&self, shared_audience: bool) -> Self {
        let mut meter = self.for_model_call(UsageCallKind::WebSearch);
        meter.shared_audience |= shared_audience;
        if let Some(rates) = &mut meter.pricing {
            rates.web_search_per_1k = Some(0);
        }
        meter
    }

    fn for_model_call(&self, call_kind: UsageCallKind) -> Self {
        Self {
            store: Arc::clone(&self.store),
            clock: Arc::clone(&self.clock),
            delegated_models: self.delegated_models.clone(),
            subject_resolver: self.subject_resolver.clone(),
            space_id: self.space_id,
            reservations: self.reservations.clone(),
            unsynced_deployment: self.unsynced_deployment.clone(),
            worker_runtime: self.worker_runtime.clone(),
            acting_user_id: self.acting_user_id,
            bot_id: self.bot_id,
            bot_name: self.bot_name.clone(),
            run_id: self.run_id,
            call_kind,
            scope: self.scope,
            provider_id: self.provider_id,
            provider_name: self.provider_name.clone(),
            model_id: self.model_id,
            model_name: self.model_name.clone(),
            pricing: self.pricing.clone(),
            skip_when_low_budget: self.skip_when_low_budget,
            shared_audience: self.shared_audience,
            sequence: Arc::clone(&self.sequence),
        }
    }

    /// Builds a meter for one lightweight audio transcription call outside a Run.
    ///
    /// The ledger row uses `UsageCallKind::Transcribe`, attributes the acting
    /// User only, and carries no `run_id` or Bot. The caller records the
    /// outcome with [`Self::record_transcription_attempt`].
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn transcribe(
        store: Arc<dyn RecordBackend>,
        clock: Arc<dyn crate::clock::Clock>,
        delegated_models: Option<Arc<dyn DelegatedModels>>,
        space_id: Option<Id>,
        acting_user_id: Id,
        scope: ProviderScope,
        provider_id: Id,
        provider_name: String,
        model_id: Id,
        model_name: String,
        pricing: Option<ModelPricing>,
    ) -> Self {
        Self {
            store,
            clock,
            delegated_models,
            subject_resolver: None,
            space_id,
            reservations: None,
            unsynced_deployment: None,
            worker_runtime: None,
            acting_user_id,
            bot_id: None,
            bot_name: None,
            run_id: None,
            call_kind: UsageCallKind::Transcribe,
            scope,
            provider_id,
            provider_name,
            model_id,
            model_name,
            pricing,
            skip_when_low_budget: false,
            shared_audience: false,
            sequence: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Builds a meter for one lightweight speech synthesis call outside a Run.
    ///
    /// The ledger row uses `UsageCallKind::Speech`, attributes the acting
    /// User, and carries no `run_id`; [`Self::with_bot`] names the Bot whose
    /// reply is read aloud. The caller records the outcome with
    /// [`Self::record_speech_attempt`].
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn speech(
        store: Arc<dyn RecordBackend>,
        clock: Arc<dyn crate::clock::Clock>,
        delegated_models: Option<Arc<dyn DelegatedModels>>,
        space_id: Option<Id>,
        acting_user_id: Id,
        scope: ProviderScope,
        provider_id: Id,
        provider_name: String,
        model_id: Id,
        model_name: String,
        pricing: Option<ModelPricing>,
    ) -> Self {
        Self {
            store,
            clock,
            delegated_models,
            subject_resolver: None,
            space_id,
            reservations: None,
            unsynced_deployment: None,
            worker_runtime: None,
            acting_user_id,
            bot_id: None,
            bot_name: None,
            run_id: None,
            call_kind: UsageCallKind::Speech,
            scope,
            provider_id,
            provider_name,
            model_id,
            model_name,
            pricing,
            skip_when_low_budget: false,
            shared_audience: false,
            sequence: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Builds a meter for one native realtime dialog session.
    ///
    /// Every response is billed as its own `UsageCallKind::Speech` row,
    /// attributed to the acting User and the Bot whose conversation is
    /// speaking, with no `run_id`. The caller records each response with
    /// [`Self::record_realtime_attempt`].
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn realtime(
        store: Arc<dyn RecordBackend>,
        clock: Arc<dyn crate::clock::Clock>,
        delegated_models: Option<Arc<dyn DelegatedModels>>,
        space_id: Option<Id>,
        acting_user_id: Id,
        scope: ProviderScope,
        provider_id: Id,
        provider_name: String,
        model_id: Id,
        model_name: String,
        pricing: Option<ModelPricing>,
    ) -> Self {
        Self {
            store,
            clock,
            delegated_models,
            subject_resolver: None,
            space_id,
            reservations: None,
            unsynced_deployment: None,
            worker_runtime: None,
            acting_user_id,
            bot_id: None,
            bot_name: None,
            run_id: None,
            call_kind: UsageCallKind::Speech,
            scope,
            provider_id,
            provider_name,
            model_id,
            model_name,
            pricing,
            skip_when_low_budget: false,
            shared_audience: false,
            sequence: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Attributes this meter's ledger rows to one Bot, such as the Bot whose
    /// reply a speech synthesis call reads aloud.
    #[must_use]
    pub fn with_bot(mut self, bot_id: Id, bot_name: String) -> Self {
        self.bot_id = Some(bot_id);
        self.bot_name = Some(bot_name);
        self
    }

    /// Attributes this meter's ledger rows to one Run, such as a Bot shell
    /// transcription invoked during an active Run.
    #[must_use]
    pub fn with_run(mut self, run_id: Id) -> Self {
        self.run_id = Some(run_id);
        self
    }

    /// Records one transcription attempt, always writing a ledger row.
    ///
    /// Unlike chat calls, a transcription can bill nothing (an unpriced Model,
    /// or a Provider that reported neither tokens nor duration) and still has
    /// to leave evidence of the attempt in the ledger. The audio duration is
    /// billed at [`ModelPricing::audio_input_per_minute`] on top of any token
    /// cost; a gateway-reported exact cost replaces both, and Deployment
    /// Models always bill from the Operator's published pricing.
    pub async fn record_transcription_attempt(
        &self,
        attempt: u32,
        usage: Usage,
        audio_milliseconds: u64,
        reported_cost_micro_usd: Option<u64>,
    ) {
        let (cost_micro_usd, cache_savings_micro_usd, pricing_status) =
            calculate_transcription_billing(
                self.scope,
                self.pricing.as_ref(),
                usage,
                audio_milliseconds,
                reported_cost_micro_usd,
            );
        self.write_usage_row(
            attempt,
            usage,
            cost_micro_usd,
            cache_savings_micro_usd,
            pricing_status,
        )
        .await;
    }

    /// Records one speech synthesis attempt, always writing a ledger row.
    ///
    /// A streaming reply is written to the ledger as soon as it starts, so the
    /// call has no token usage to report yet: the input `text_chars` bill at
    /// [`ModelPricing::tts_per_million_chars`] on top of any token cost, and a
    /// row is written even when both cost nothing. A gateway-reported exact
    /// cost replaces both, and Deployment Models always bill from the
    /// Operator's published pricing.
    pub async fn record_speech_attempt(
        &self,
        attempt: u32,
        text_chars: u64,
        usage: Usage,
        reported_cost_micro_usd: Option<u64>,
    ) {
        let (cost_micro_usd, cache_savings_micro_usd, pricing_status) = calculate_speech_billing(
            self.scope,
            self.pricing.as_ref(),
            usage,
            text_chars,
            reported_cost_micro_usd,
        );
        self.write_usage_row(
            attempt,
            usage,
            cost_micro_usd,
            cache_savings_micro_usd,
            pricing_status,
        )
        .await;
    }

    /// Records one native realtime response.
    ///
    /// Each response writes one row even when its token counters total zero;
    /// a Provider error that still reported usage reaches this method too.
    /// The detailed realtime tokens bill at the realtime rate table, while
    /// the ledger row carries the folded [`Usage`] vocabulary.
    pub async fn record_realtime_attempt(
        &self,
        attempt: u32,
        usage: RealtimeUsage,
        reported_cost_micro_usd: Option<u64>,
    ) {
        let (cost_micro_usd, cache_savings_micro_usd, pricing_status) = calculate_realtime_billing(
            self.scope,
            self.pricing.as_ref(),
            usage,
            reported_cost_micro_usd,
        );
        self.write_usage_row(
            attempt,
            usage.to_usage(),
            cost_micro_usd,
            cache_savings_micro_usd,
            pricing_status,
        )
        .await;
    }

    /// Renews one in-flight reservation for a long-lived call.
    ///
    /// The reservation amount is recomputed from the same estimate shape
    /// [`Self::begin_attempt`] uses, and the current Deployment credit / Member
    /// quota is read again through the admission budget reader before the
    /// fresh snapshots are handed to [`ReservationGuard::renew_with_budgets`].
    /// The hold is replaced atomically under the tracker's lock; the guard is
    /// never dropped and reacquired, and the active count stays one. A budget
    /// read or refusal failure leaves the previous hold untouched and returns
    /// an error (fail closed). Refusals use the same privacy mapping as
    /// admission.
    pub async fn renew_attempt(
        &self,
        guard: &mut ReservationGuard,
        estimate: CallEstimate,
    ) -> Result<(), String> {
        let reserve = estimate_call_reservation_micro_usd(self.pricing.as_ref(), estimate);
        let worker = self.worker_runtime();
        let context = self.quota_check_context(worker.as_deref(), self.clock.now());
        let budgets = read_quota_budgets_for_renewal(&context, reserve)
            .await
            .map_err(|refusal| self.refusal_message(refusal))?;
        guard
            .renew_with_budgets(reserve, budgets.deployment, budgets.member)
            .map_err(|refusal| self.refusal_message(refusal))
    }

    /// Writes one immutable ledger row and runs its notifications and
    /// Deployment debit.
    async fn write_usage_row(
        &self,
        attempt: u32,
        usage: Usage,
        cost_micro_usd: u64,
        cache_savings_micro_usd: u64,
        pricing_status: PricingStatus,
    ) {
        let seq = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        let now = self.clock.now();
        // Include the retry attempt index and a fresh per-attempt UUID
        // alongside the Run id (or the stable `assist` prefix for a call
        // outside a Run), call_kind, and sequence so every upstream attempt
        // (including retries, resumed Runs, mid-run compactions, assist calls,
        // and transcriptions) persists its own immutable row without
        // colliding, while Control Plane reconciliation reuses this exact key.
        let attempt_id = Id::new();
        let idempotency_key = match self.run_id {
            Some(run_id) => format!(
                "{}:{}:{}:a{}:{}",
                run_id,
                self.call_kind.as_str(),
                seq,
                attempt,
                attempt_id
            ),
            None => format!(
                "assist:{}:{}:a{}:{}",
                self.call_kind.as_str(),
                seq,
                attempt,
                attempt_id
            ),
        };
        let row_id = Id::new();
        let is_deployment = self.scope == ProviderScope::Deployment;
        let row = UsageRecordRow {
            id: row_id,
            idempotency_key: idempotency_key.clone(),
            created_at: now.as_microseconds(),
            month_key: now.utc_month_key(),
            day_key: now.date(),
            acting_user_id: self.acting_user_id,
            bot_id: self.bot_id,
            bot_name: self.bot_name.clone(),
            run_id: self.run_id,
            call_kind: self.call_kind,
            provider_scope: self.scope,
            provider_id: self.provider_id,
            provider_name: self.provider_name.clone(),
            model_name: self.model_name.clone(),
            usage,
            cost_micro_usd,
            cache_savings_micro_usd,
            pricing_status,
            deployment_synced: !is_deployment,
        };
        // Persist the Space ledger row FIRST so a crash or transient Control
        // Plane debit failure leaves an unsynced durable row that reconciles
        // idempotently with the same idempotency_key. If local Space storage
        // fails transiently, still debit the Control Plane so real upstream
        // Operator spend is not lost while subsequent pre-flight checks fail
        // closed until local storage recovers.
        let persisted = match self.store.record_usage(row.clone()).await {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(
                    target: "neha::billing",
                    event = "billing.usage_record_failed",
                    run_id = ?self.run_id,
                    attempt,
                    error = %error,
                    "failed to persist local Space usage ledger row"
                );
                false
            }
        };
        // A Space-provided Model call also spends the owner's monthly limit,
        // and a Space Model never reaches a Control Plane debit. Wake the
        // owner's running Hosted Computers even when this call leaves the
        // shared credit untouched.
        if persisted
            && self.scope == ProviderScope::Space
            && let Some(worker) = self.worker_runtime()
        {
            worker.notify_owner_billing_change(self.acting_user_id);
        }
        if is_deployment
            && let (Some(delegated), Some(space_id)) =
                (self.delegated_models.as_ref(), self.space_id)
        {
            let subject = match self.subject_resolver.as_deref() {
                Some(resolver) => match resolver.subject_for_user(self.acting_user_id).await {
                    Ok(subject) => subject,
                    Err(error) => {
                        if let Some(flag) = &self.unsynced_deployment {
                            flag.mark();
                        }
                        if persisted && let Some(worker) = self.worker_runtime() {
                            worker.notify_owner_billing_change(self.acting_user_id);
                        }
                        tracing::warn!(
                            target: "neha::billing",
                            event = "billing.subject_lookup_failed",
                            %space_id,
                            run_id = ?self.run_id,
                            attempt,
                            user_id = %self.acting_user_id,
                            error = %error,
                            "deferred Deployment credit debit because delegated subject lookup failed; will reconcile idempotently"
                        );
                        return;
                    }
                },
                None => None,
            };
            let host_key = format!("{space_id}:{idempotency_key}");
            let debit = DeploymentUsageDebit {
                idempotency_key: host_key,
                space_id,
                subject,
                provider_id: self.provider_id,
                model_id: Some(self.model_id),
                model_name: self.model_name.clone(),
                usage,
                cost_micro_usd,
                cache_savings_micro_usd,
                created_at: now.as_microseconds(),
                month_key: now.utc_month_key(),
                day_key: now.date(),
            };
            match delegated.record_debit(debit).await {
                Ok(()) => {
                    if persisted
                        && let Err(error) = self.store.mark_deployment_usage_synced(row_id).await
                    {
                        if let Some(flag) = &self.unsynced_deployment {
                            flag.mark();
                        }
                        tracing::warn!(
                            target: "neha::billing",
                            event = "billing.deployment_mark_synced_failed",
                            %space_id,
                            run_id = ?self.run_id,
                            error = %error,
                            "Control Plane debit committed, but marking local row synced failed"
                        );
                    }
                    let worker = self.worker_runtime();
                    if self
                        .unsynced_deployment
                        .as_deref()
                        .is_some_and(UnsyncedDeploymentFlag::is_marked)
                    {
                        reconcile_unsynced_deployment_usage(
                            self.store.as_ref(),
                            delegated,
                            space_id,
                            self.subject_resolver.as_deref(),
                            worker.as_deref(),
                            self.unsynced_deployment.as_deref(),
                        )
                        .await;
                    }
                    // A Deployment Model debit can exhaust the Acting User's
                    // Account credit; wake that User's running Hosted Computers
                    // without waiting for their next 60-second slice.
                    if let Some(worker) = worker {
                        worker.notify_owner_billing_change(self.acting_user_id);
                    }
                }
                Err(error) => {
                    if let Some(flag) = &self.unsynced_deployment {
                        flag.mark();
                    }
                    if persisted && let Some(worker) = self.worker_runtime() {
                        worker.notify_owner_billing_change(self.acting_user_id);
                    }
                    tracing::warn!(
                        target: "neha::billing",
                        event = "billing.deployment_debit_deferred",
                        %space_id,
                        run_id = ?self.run_id,
                        attempt,
                        error = %error,
                        "deferred Deployment credit debit; will reconcile idempotently"
                    );
                }
            }
        }
    }
}

impl UsageMeter for RunUsageMeter {
    fn scope(&self) -> ProviderScope {
        self.scope
    }

    fn begin_attempt(
        &self,
        estimate: CallEstimate,
    ) -> BoxMeterFuture<'_, Result<Option<ReservationGuard>, String>> {
        Box::pin(async move {
            let reserve = estimate_call_reservation_micro_usd(self.pricing.as_ref(), estimate);
            let worker = self.worker_runtime();
            let context = self.quota_check_context(worker.as_deref(), self.clock.now());
            check_and_reserve_quota(context, reserve)
                .await
                .map_err(|refusal| self.refusal_message(refusal))
        })
    }

    fn record_attempt(
        &self,
        attempt: u32,
        usage: Usage,
        reported_cost_micro_usd: Option<u64>,
    ) -> BoxMeterFuture<'_, ()> {
        Box::pin(async move {
            if usage.is_empty() && reported_cost_micro_usd.unwrap_or(0) == 0 {
                return;
            }
            let (cost_micro_usd, cache_savings_micro_usd, pricing_status) = calculate_call_billing(
                self.scope,
                self.pricing.as_ref(),
                usage,
                reported_cost_micro_usd,
            );
            self.write_usage_row(
                attempt,
                usage,
                cost_micro_usd,
                cache_savings_micro_usd,
                pricing_status,
            )
            .await;
        })
    }
}

/// Computes `(cost_micro_usd, cache_savings_micro_usd, pricing_status)` for one
/// transcription attempt.
///
/// Token billing follows [`calculate_call_billing`]. An audio duration adds
/// [`ModelPricing::calculate_audio_input`] on top only when the call was
/// priced: a gateway-reported exact cost already covers the whole call, and
/// Deployment Models ignore reported costs in favour of published pricing.
#[must_use]
fn calculate_transcription_billing(
    scope: ProviderScope,
    pricing: Option<&ModelPricing>,
    usage: Usage,
    audio_milliseconds: u64,
    reported_cost_micro_usd: Option<u64>,
) -> (u64, u64, PricingStatus) {
    calculate_call_billing_with_surcharge(scope, pricing, usage, reported_cost_micro_usd, |rates| {
        rates.calculate_audio_input(audio_milliseconds)
    })
}

/// Computes `(cost_micro_usd, cache_savings_micro_usd, pricing_status)` for one
/// speech synthesis attempt.
///
/// Token billing follows [`calculate_call_billing`]. The input text adds
/// [`ModelPricing::calculate_tts_characters`] on top under the same rule an
/// audio duration follows for a transcription.
#[must_use]
fn calculate_speech_billing(
    scope: ProviderScope,
    pricing: Option<&ModelPricing>,
    usage: Usage,
    text_chars: u64,
    reported_cost_micro_usd: Option<u64>,
) -> (u64, u64, PricingStatus) {
    calculate_call_billing_with_surcharge(scope, pricing, usage, reported_cost_micro_usd, |rates| {
        rates.calculate_tts_characters(text_chars)
    })
}

/// Computes `(cost_micro_usd, cache_savings_micro_usd, pricing_status)` for
/// one native realtime response.
///
/// The realtime rate table prices text, audio and cached text input
/// separately; a gateway-reported exact cost covers the response for Space
/// and Personal Models, while Deployment Models always bill from the
/// Operator's published realtime rates.
#[must_use]
fn calculate_realtime_billing(
    scope: ProviderScope,
    pricing: Option<&ModelPricing>,
    usage: RealtimeUsage,
    reported_cost_micro_usd: Option<u64>,
) -> (u64, u64, PricingStatus) {
    let realtime = pricing.and_then(|rates| rates.realtime_pricing());
    if scope != ProviderScope::Deployment
        && let Some(reported) = reported_cost_micro_usd
    {
        let savings = realtime.map_or(0, |rates| rates.calculate(usage).cache_savings_micro_usd);
        return (reported, savings, PricingStatus::Reported);
    }
    match realtime {
        Some(rates) => {
            let calculation = rates.calculate(usage);
            (
                calculation.cost_micro_usd,
                calculation.cache_savings_micro_usd,
                PricingStatus::Priced,
            )
        }
        None => (0, 0, PricingStatus::Unpriced),
    }
}

/// Bills one call by token usage plus a surcharge its measured quantity adds.
///
/// The surcharge is added only when the call was priced from the rate table:
/// a gateway-reported exact cost already covers the whole call, an unpriced
/// Model has no rate to apply, and Deployment Models ignore reported costs in
/// favour of published pricing (which [`calculate_call_billing`] settles first).
fn calculate_call_billing_with_surcharge(
    scope: ProviderScope,
    pricing: Option<&ModelPricing>,
    usage: Usage,
    reported_cost_micro_usd: Option<u64>,
    surcharge: impl FnOnce(&ModelPricing) -> u64,
) -> (u64, u64, PricingStatus) {
    let (base_cost_micro_usd, cache_savings_micro_usd, pricing_status) =
        calculate_call_billing(scope, pricing, usage, reported_cost_micro_usd);
    let surcharge_micro_usd = if pricing_status == PricingStatus::Priced {
        pricing.map_or(0, surcharge)
    } else {
        0
    };
    (
        base_cost_micro_usd.saturating_add(surcharge_micro_usd),
        cache_savings_micro_usd,
        pricing_status,
    )
}

#[cfg(test)]
mod tests {
    use neha::usage::{
        ModelPricing, PricingStatus, ProviderScope, RealtimePricing, RealtimeUsage, Usage,
    };

    use super::{
        calculate_realtime_billing, calculate_speech_billing, calculate_transcription_billing,
    };

    fn pricing(input: u64, output: u64, audio: Option<u64>) -> ModelPricing {
        ModelPricing {
            input,
            output,
            cache_read: None,
            cache_write: None,
            reasoning: None,
            context_over_200k: None,
            audio_input_per_minute: audio,
            tts_per_million_chars: None,
            web_search_per_1k: None,
            realtime: None,
        }
    }

    fn speech_pricing(input: u64, output: u64, per_million_chars: Option<u64>) -> ModelPricing {
        ModelPricing {
            tts_per_million_chars: per_million_chars,
            ..pricing(input, output, None)
        }
    }

    fn usage() -> Usage {
        Usage {
            uncached_input: 1_000_000,
            output: 500_000,
            ..Usage::default()
        }
    }

    #[test]
    fn transcription_billing_adds_audio_duration_to_token_cost() {
        let rates = pricing(1_000_000, 2_000_000, Some(6_000));
        // $1.00 input + $1.00 output + $0.006 for one minute of audio.
        let (cost, savings, status) = calculate_transcription_billing(
            ProviderScope::Space,
            Some(&rates),
            usage(),
            60_000,
            None,
        );
        assert_eq!(cost, 2_006_000);
        assert_eq!(savings, 0);
        assert_eq!(status, PricingStatus::Priced);
    }

    #[test]
    fn realtime_billing_prices_audio_text_and_cached_input() {
        let rates = ModelPricing {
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
        let (cost, savings, status) =
            calculate_realtime_billing(ProviderScope::Space, Some(&rates), usage, None);
        assert_eq!(cost, 28_700_000);
        assert_eq!(savings, 900_000);
        assert_eq!(status, PricingStatus::Priced);

        let (reported, _, status) =
            calculate_realtime_billing(ProviderScope::Space, Some(&rates), usage, Some(42_000));
        assert_eq!(reported, 42_000);
        assert_eq!(status, PricingStatus::Reported);

        let (deployment, _, status) = calculate_realtime_billing(
            ProviderScope::Deployment,
            Some(&rates),
            usage,
            Some(42_000),
        );
        assert_eq!(deployment, 28_700_000, "Deployment uses operator rates");
        assert_eq!(status, PricingStatus::Priced);

        let unpriced = calculate_realtime_billing(
            ProviderScope::Space,
            Some(&ModelPricing::free()),
            usage,
            None,
        );
        assert_eq!(unpriced, (0, 0, PricingStatus::Unpriced));
    }

    #[test]
    fn transcription_billing_prefers_a_reported_cost_without_adding_audio() {
        let rates = pricing(1_000_000, 2_000_000, Some(6_000));
        let (cost, savings, status) = calculate_transcription_billing(
            ProviderScope::Personal,
            Some(&rates),
            usage(),
            60_000,
            Some(42_000),
        );
        assert_eq!(cost, 42_000);
        assert_eq!(savings, 0);
        assert_eq!(status, PricingStatus::Reported);

        // Cache savings still reflect the pricing table beside a reported cost.
        let cached = ModelPricing {
            cache_read: Some(100_000),
            ..rates.clone()
        };
        let cached_usage = Usage {
            uncached_input: 0,
            cache_read: 1_000_000,
            ..Usage::default()
        };
        let (cost, savings, status) = calculate_transcription_billing(
            ProviderScope::Space,
            Some(&cached),
            cached_usage,
            60_000,
            Some(42_000),
        );
        assert_eq!(cost, 42_000);
        assert_eq!(savings, 900_000);
        assert_eq!(status, PricingStatus::Reported);
    }

    #[test]
    fn deployment_transcription_billing_ignores_reported_cost() {
        let rates = pricing(1_000_000, 2_000_000, Some(6_000));
        let (cost, savings, status) = calculate_transcription_billing(
            ProviderScope::Deployment,
            Some(&rates),
            usage(),
            60_000,
            Some(999_999),
        );
        assert_eq!(cost, 2_006_000);
        assert_eq!(savings, 0);
        assert_eq!(status, PricingStatus::Priced);

        let (cost, savings, status) = calculate_transcription_billing(
            ProviderScope::Deployment,
            None,
            usage(),
            60_000,
            Some(999_999),
        );
        assert_eq!(cost, 0);
        assert_eq!(savings, 0);
        assert_eq!(status, PricingStatus::Unpriced);
    }

    #[test]
    fn zero_usage_transcription_billing_still_classifies_cost() {
        let rates = pricing(1_000_000, 2_000_000, Some(6_000));
        assert_eq!(
            calculate_transcription_billing(ProviderScope::Space, None, Usage::default(), 0, None,),
            (0, 0, PricingStatus::Unpriced)
        );
        assert_eq!(
            calculate_transcription_billing(
                ProviderScope::Space,
                Some(&rates),
                Usage::default(),
                0,
                None,
            ),
            (0, 0, PricingStatus::Priced)
        );
        assert_eq!(
            calculate_transcription_billing(
                ProviderScope::Space,
                Some(&rates),
                Usage::default(),
                60_000,
                None,
            ),
            (6_000, 0, PricingStatus::Priced)
        );
        assert_eq!(
            calculate_transcription_billing(
                ProviderScope::Personal,
                Some(&rates),
                Usage::default(),
                60_000,
                Some(0),
            ),
            (0, 0, PricingStatus::Reported)
        );
    }

    #[test]
    fn speech_billing_adds_input_characters_to_token_cost() {
        // $0.60/1M text input tokens, $12/1M audio output tokens, and the
        // ~$16 per 1M input characters that audio output works out to.
        let rates = speech_pricing(600_000, 12_000_000, Some(16_000_000));
        let (cost, savings, status) = calculate_speech_billing(
            ProviderScope::Space,
            Some(&rates),
            Usage {
                uncached_input: 1_000_000,
                output: 500_000,
                ..Usage::default()
            },
            4_096,
            None,
        );
        // $0.60 input + $6.00 output + $0.065536 for the text.
        assert_eq!(cost, 6_665_536);
        assert_eq!(savings, 0);
        assert_eq!(status, PricingStatus::Priced);

        // A streaming reply is billed before any token usage is known, so the
        // text alone carries the charge.
        let chars_only = speech_pricing(0, 0, Some(15_000_000));
        assert_eq!(
            calculate_speech_billing(
                ProviderScope::Space,
                Some(&chars_only),
                Usage::default(),
                4_096,
                None,
            ),
            (61_440, 0, PricingStatus::Priced)
        );
    }

    #[test]
    fn speech_billing_prefers_a_reported_cost_and_ignores_it_for_deployment() {
        let rates = speech_pricing(600_000, 12_000_000, Some(16_000_000));
        let usage = Usage {
            uncached_input: 1_000_000,
            output: 500_000,
            ..Usage::default()
        };
        // A gateway-reported exact cost covers the whole call: no text add-on.
        assert_eq!(
            calculate_speech_billing(
                ProviderScope::Personal,
                Some(&rates),
                usage,
                4_096,
                Some(42_000),
            ),
            (42_000, 0, PricingStatus::Reported)
        );
        // Deployment Models bill from the Operator's pricing, text included.
        assert_eq!(
            calculate_speech_billing(
                ProviderScope::Deployment,
                Some(&rates),
                usage,
                4_096,
                Some(999_999),
            ),
            (6_665_536, 0, PricingStatus::Priced)
        );
    }

    #[test]
    fn unpriced_or_free_speech_bills_no_characters() {
        assert_eq!(
            calculate_speech_billing(ProviderScope::Space, None, Usage::default(), 4_096, None),
            (0, 0, PricingStatus::Unpriced)
        );
        assert_eq!(
            calculate_speech_billing(
                ProviderScope::Space,
                Some(&ModelPricing::free()),
                Usage::default(),
                4_096,
                None,
            ),
            (0, 0, PricingStatus::Priced)
        );
        // An explicit free rate stays a priced Model for quota admission.
        let free = speech_pricing(0, 0, Some(0));
        assert_eq!(
            calculate_speech_billing(
                ProviderScope::Space,
                Some(&free),
                Usage::default(),
                4_096,
                None,
            ),
            (0, 0, PricingStatus::Priced)
        );
        // A transcription-only rate never charges a synthesis call.
        let transcription_only = speech_pricing(1_000_000, 2_000_000, None);
        assert_eq!(
            calculate_speech_billing(
                ProviderScope::Space,
                Some(&transcription_only),
                Usage::default(),
                4_096,
                None,
            ),
            (0, 0, PricingStatus::Priced)
        );
    }
}
