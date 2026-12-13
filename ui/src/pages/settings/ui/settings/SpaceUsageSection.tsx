import { createEffect, createMemo, createSignal, createUniqueId, For, Show } from "solid-js";
import { roleLabel } from "@/shared/account";
import type {
  Account,
  ComputerUsageRow,
  MemberQuotaMode,
  MemberUsageRow,
  SpaceQuotaGetResult,
  UsagePeriod,
  UsageSummaryResult,
} from "@/shared/api";
import { locale, type MessageKey, t } from "@/shared/i18n";
import { tokenCount } from "@/shared/lib/format";
import {
  formatComputeDuration,
  formatCostCoverage,
  formatMicroUsd,
  microUsdToInput,
  parseUsdInputToMicroUsd,
  scopeCoverage,
  totalTokens,
} from "@/shared/lib/usage";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import type { SettingsReadStatus } from "../../model/store";
import UsagePeriodPicker from "./UsagePeriodPicker";
import "./SpaceUsageSection.css";

function periodLabel(period: UsagePeriod): MessageKey {
  return `settings.usage.period.${period}` as MessageKey;
}

function modeLabel(mode: MemberQuotaMode): MessageKey {
  return `settings.spaceUsage.mode.${mode}` as MessageKey;
}

function scopeCost(answer: UsageSummaryResult, scope: "space" | "deployment") {
  const { calls, unpriced } = scopeCoverage(answer, scope);
  const amount =
    scope === "space" ? answer.space_owned_cost_micro_usd : answer.deployment_cost_micro_usd;
  return formatCostCoverage(amount, unpriced, calls);
}

// This is a history of spending, not the editable quota roster. In particular
// it can include someone who no longer belongs to the Space.
function MemberSpend(props: { rows: MemberUsageRow[]; compute: boolean; local: boolean }) {
  const amount = (row: MemberUsageRow, cost: number) =>
    formatCostCoverage(cost, row.unpriced_calls, row.calls);
  return (
    <section class="space-usage__table-block">
      <h4 class="space-usage__subtitle">{t("settings.spaceUsage.members.periodSpend")}</h4>
      <dl class="space-usage__history">
        <For each={props.rows}>
          {(row) => (
            <div>
              <dt>{row.display_name}</dt>
              <dd>
                <Show when={props.compute}>
                  <span class="space-usage__meta">
                    {t("settings.usage.kind.model")}{" "}
                    {amount(row, row.period_spent_micro_usd - (row.compute_cost_micro_usd ?? 0))}
                    {" · "}
                    {t("settings.usage.kind.compute")}{" "}
                    {props.local ? "" : `${formatMicroUsd(row.compute_cost_micro_usd ?? 0)} · `}
                    {formatComputeDuration(row.compute_seconds ?? 0)}
                  </span>
                </Show>
                <strong>{amount(row, row.period_spent_micro_usd)}</strong>
              </dd>
            </div>
          )}
        </For>
      </dl>
    </section>
  );
}

/** Names the UTC billing month the limits below belong to. */
function monthLabel(monthKey: string | undefined): string {
  if (!monthKey) return "";
  const date = new Date(`${monthKey}-01T00:00:00Z`);
  if (Number.isNaN(date.getTime())) return monthKey;
  return new Intl.DateTimeFormat(locale(), {
    month: "long",
    year: "numeric",
    timeZone: "UTC",
  }).format(date);
}

// Space Usage & Limits is the Owner's and Admin's bill: the Space's estimated
// cost first, then the monthly limits it enforces. A period change never leaves
// the previous period's figures under the new choice, and a quota edit is only
// offered after the quota read succeeded.
export default function SpaceUsageSection(props: {
  shown: boolean;
  account: Account;
  period: UsagePeriod;
  summary: UsageSummaryResult | null;
  summaryStatus: SettingsReadStatus;
  quota: SpaceQuotaGetResult | null;
  quotaStatus: SettingsReadStatus;
  /** Whether this Space runs worker-backed Hosted Computers. */
  computeSupported: boolean;
  /** A Local Deployment bills no Hosted Compute, so no price or cost is shown. */
  isLocalDeployment?: boolean;
  busy: boolean;
  onPeriod: (period: UsagePeriod) => Promise<void>;
  onRefresh: () => Promise<void>;
  onSetDefaultLimit: (limitMicroUsd: number | null) => Promise<boolean>;
  onSetMemberLimit: (
    userId: string,
    mode: MemberQuotaMode,
    limitMicroUsd: number | null,
  ) => Promise<boolean>;
  onOpenModels: () => void;
}) {
  const [editingDefault, setEditingDefault] = createSignal(false);
  const [defaultDraft, setDefaultDraft] = createSignal("");
  const [defaultError, setDefaultError] = createSignal<string | null>(null);
  const [armedClearDefault, setArmedClearDefault] = createSignal(false);
  const [editingMember, setEditingMember] = createSignal<string | null>(null);
  const [memberMode, setMemberMode] = createSignal<MemberQuotaMode>("default");
  const [memberDraft, setMemberDraft] = createSignal("");
  const [memberError, setMemberError] = createSignal<string | null>(null);
  const [armedClearMember, setArmedClearMember] = createSignal<string | null>(null);
  const [feedback, setFeedback] = createSignal<string | null>(null);
  const [writeError, setWriteError] = createSignal<string | null>(null);
  const [saving, setSaving] = createSignal(false);
  const defaultHintId = createUniqueId();
  const memberHintId = createUniqueId();

  const busy = () => props.busy || saving();
  const isOwner = () => props.account.role === "owner";
  // Only a successful quota read may open an editor: a failed or pending read
  // is neither "unlimited" nor editable.
  const quotaReady = () => props.quotaStatus === "ready" && props.quota != null;
  const defaultLimit = () => props.quota?.default_monthly_limit_micro_usd ?? null;

  // A summary is shown only when it belongs to the chosen period. The model
  // clears it on a period change, and this guard keeps a late or mismatched
  // answer from lending old figures to the new period.
  const summary = () => {
    const answer = props.summary;
    if (props.summaryStatus !== "ready" || answer == null) return null;
    return answer.period === props.period ? answer : null;
  };
  const awaitingSummary = () =>
    props.summaryStatus !== "error" &&
    summary() == null &&
    (props.summaryStatus !== "ready" || props.summary != null);

  const members = () => (quotaReady() ? (props.quota?.members ?? []) : []);
  const summaryMembers = createMemo(
    () => new Map((summary()?.by_member ?? []).map((row) => [row.user_id, row])),
  );

  const defaultMemberNames = () =>
    members()
      .filter((row) => row.mode === "default")
      .map((row) => row.display_name)
      .join(", ");

  // Hosted Compute stays out of a Space that neither runs Hosted Computers nor
  // holds any Compute history, so an empty block never implies a charge.
  const hasCompute = () => {
    if (props.computeSupported) return true;
    const answer = summary();
    if (answer == null) return false;
    return (
      (answer.compute_cost_micro_usd ?? 0) > 0 ||
      (answer.compute_seconds ?? 0) > 0 ||
      (answer.compute_sessions ?? 0) > 0
    );
  };

  const credit = () => {
    const answer = summary();
    if (quotaReady()) return props.quota?.deployment_credit ?? answer?.deployment_credit ?? null;
    return answer?.deployment_credit ?? null;
  };

  const unpriced = () => {
    const answer = summary();
    if (quotaReady()) {
      return props.quota?.unpriced_space_models ?? answer?.unpriced_space_models ?? [];
    }
    return answer?.unpriced_space_models ?? [];
  };

  // The Control Plane names a Computer's owner; an older answer omits the
  // field, so the row still reads from the Member list when it can.
  type ComputerRow = ComputerUsageRow & {
    owner_name?: string | null;
    owner_user_id?: string | null;
  };
  const ownerOf = (row: ComputerRow): string => {
    const named = row.owner_name?.trim();
    if (named) return named;
    const id = row.owner_user_id;
    if (!id) return "—";
    return summaryMembers().get(id)?.display_name ?? id;
  };

  createEffect(
    () => props.quotaStatus,
    (status) => {
      if (status === "ready") return;
      // A quota that is loading or failed cannot keep an editor open on values
      // that are no longer confirmed.
      setEditingDefault(false);
      setEditingMember(null);
      setArmedClearDefault(false);
      setArmedClearMember(null);
      setDefaultError(null);
      setMemberError(null);
    },
  );

  createEffect(
    () => props.shown,
    (shown) => {
      if (shown) return;
      setArmedClearDefault(false);
      setArmedClearMember(null);
    },
  );

  function clearTransient() {
    setFeedback(null);
    setWriteError(null);
  }

  function canEditMember(row: MemberUsageRow): boolean {
    if (!quotaReady()) return false;
    if (isOwner()) return true;
    return row.role === "member";
  }

  function startEditDefault() {
    if (!isOwner() || !quotaReady() || busy()) return;
    clearTransient();
    setDefaultDraft(microUsdToInput(defaultLimit()));
    setDefaultError(null);
    setArmedClearDefault(false);
    setEditingDefault(true);
  }

  function cancelEditDefault() {
    if (busy()) return;
    clearTransient();
    setEditingDefault(false);
    setDefaultError(null);
    setArmedClearDefault(false);
  }

  async function writeDefaultLimit(limitMicroUsd: number | null) {
    setSaving(true);
    try {
      if (await props.onSetDefaultLimit(limitMicroUsd)) {
        setEditingDefault(false);
        setArmedClearDefault(false);
        setDefaultError(null);
        setFeedback(t("settings.spaceUsage.defaultLimit.saved"));
        return;
      }
      setWriteError(t("settings.spaceUsage.saveError"));
    } finally {
      setSaving(false);
    }
  }

  async function saveDefaultLimit() {
    if (busy() || !isOwner() || !quotaReady() || armedClearDefault()) return;
    setDefaultError(null);
    clearTransient();
    const raw = defaultDraft().trim();
    // Empty is not a removal. Removing a limit has one explicit, confirmed
    // path, and 0 stays a real zero allowance rather than "unlimited".
    if (raw === "") {
      setDefaultError(t("settings.spaceUsage.invalidUsdEmpty"));
      return;
    }
    const parsed = parseUsdInputToMicroUsd(raw);
    if (parsed === null) {
      setDefaultError(t("settings.spaceUsage.invalidUsd"));
      return;
    }
    await writeDefaultLimit(parsed);
  }

  async function clearDefaultLimit() {
    if (busy() || !isOwner() || !quotaReady() || !armedClearDefault()) return;
    clearTransient();
    await writeDefaultLimit(null);
  }

  function startEditMember(row: MemberUsageRow) {
    if (!canEditMember(row) || busy()) return;
    clearTransient();
    setMemberError(null);
    setEditingMember(row.user_id);
    setMemberMode(row.mode);
    setMemberDraft(
      row.mode === "custom" && row.effective_limit_micro_usd != null
        ? microUsdToInput(row.effective_limit_micro_usd)
        : "",
    );
    setArmedClearMember(null);
  }

  function cancelEditMember() {
    if (busy()) return;
    clearTransient();
    setEditingMember(null);
    setMemberError(null);
    setArmedClearMember(null);
  }

  // Removing a cap is confirmed even when it comes from choosing the default,
  // because a default of "unlimited" removes the Member's limit just as surely.
  function removesMemberLimit(row: MemberUsageRow, mode: MemberQuotaMode): boolean {
    if (row.effective_limit_micro_usd == null) return false;
    if (mode === "unlimited") return true;
    if (mode === "default") return defaultLimit() == null;
    return false;
  }

  async function writeMemberLimit(
    userId: string,
    mode: MemberQuotaMode,
    limitMicroUsd: number | null,
  ) {
    clearTransient();
    setSaving(true);
    try {
      if (await props.onSetMemberLimit(userId, mode, limitMicroUsd)) {
        setEditingMember(null);
        setArmedClearMember(null);
        setMemberError(null);
        setFeedback(t("settings.spaceUsage.memberSaved"));
        return;
      }
      setWriteError(t("settings.spaceUsage.saveError"));
    } finally {
      setSaving(false);
    }
  }

  async function saveMemberLimit(row: MemberUsageRow) {
    if (busy() || !canEditMember(row)) return;
    setMemberError(null);
    clearTransient();
    const mode = memberMode();
    if (mode === "custom") {
      const raw = memberDraft().trim();
      if (raw === "") {
        setMemberError(t("settings.spaceUsage.invalidUsdEmpty"));
        return;
      }
      const parsed = parseUsdInputToMicroUsd(raw);
      if (parsed === null) {
        setMemberError(t("settings.spaceUsage.invalidUsd"));
        return;
      }
      await writeMemberLimit(row.user_id, "custom", parsed);
      return;
    }
    if (removesMemberLimit(row, mode)) {
      setArmedClearMember(row.user_id);
      return;
    }
    await writeMemberLimit(row.user_id, mode, null);
  }

  function defaultModeLabel(): string {
    const limit = defaultLimit();
    return `${t("settings.spaceUsage.mode.default")} · ${
      limit == null ? t("settings.spaceUsage.mode.unlimited") : formatMicroUsd(limit)
    }`;
  }

  return (
    <Show when={props.shown}>
      <section
        class="settings-section space-usage"
        aria-busy={props.summaryStatus === "loading" ? "true" : undefined}
      >
        <h2 class="settings-section__title">{t("settings.spaceUsage.title")}</h2>
        <UsagePeriodPicker
          period={props.period}
          disabled={props.summaryStatus === "loading"}
          onPeriod={props.onPeriod}
        />

        <Show when={feedback()}>
          <p class="panel__note" role="status">
            {feedback()}
          </p>
        </Show>
        <Show when={writeError()}>
          <p class="panel__note space-usage__error" role="alert">
            {writeError()}
          </p>
        </Show>

        <Show when={props.summaryStatus === "error" || props.quotaStatus === "error"}>
          <div class="space-usage__read-error">
            <Show when={props.summaryStatus === "error"}>
              <p class="panel__note" role="alert">
                {t("settings.spaceUsage.read.usageError")}
              </p>
            </Show>
            <Show when={props.quotaStatus === "error"}>
              <p class="panel__note" role="alert">
                {t("settings.spaceUsage.read.quotaError")}
              </p>
            </Show>
            <button
              class="btn btn--quiet btn--sm"
              type="button"
              disabled={busy()}
              onClick={() => void props.onRefresh()}
            >
              {t("common.retry")}
            </button>
          </div>
        </Show>

        <Show when={awaitingSummary()}>
          <p class="rows__empty" role="status">
            {t("common.loading")}
          </p>
        </Show>

        <Show when={summary()}>
          {(answer) => (
            <>
              <div class="space-usage__summary">
                <div class="space-usage__summary-copy">
                  <p class="space-usage__summary-label">{t("settings.spaceUsage.summary.label")}</p>
                  <p class="space-usage__summary-hint">{t("settings.spaceUsage.summary.hint")}</p>
                </div>
                <div class="space-usage__amount-block">
                  <p class="space-usage__amount">
                    {formatCostCoverage(
                      answer().total_cost_micro_usd,
                      answer().unpriced_calls,
                      answer().call_count,
                    )}
                  </p>
                  <Show when={answer().unpriced_calls > 0}>
                    <p class="space-usage__amount-note">
                      {t("settings.spaceUsage.unpricedCalls", {
                        count: answer().unpriced_calls,
                      })}
                    </p>
                  </Show>
                </div>
              </div>

              <details class="space-usage__details">
                <summary class="space-usage__details-title">
                  <span>{t("settings.spaceUsage.detail.title")}</span>
                  <Icon name="chevron-down" size="sm" class="space-usage__details-icon" />
                </summary>
                <div class="space-usage__detail-body">
                  <dl class="space-usage__facts">
                    <div>
                      <dt>{t("settings.usage.kpi.cacheSavings")}</dt>
                      <dd>{formatMicroUsd(answer().cache_savings_micro_usd)}</dd>
                    </div>
                    <div>
                      <dt>{t("settings.usage.kpi.tokens")}</dt>
                      <dd>{tokenCount(totalTokens(answer().usage))}</dd>
                    </div>
                    <div>
                      <dt>{t("settings.usage.kpi.runs")}</dt>
                      <dd>{answer().run_count.toLocaleString()}</dd>
                    </div>
                    <div>
                      <dt>{t("settings.usage.col.calls")}</dt>
                      <dd>{answer().call_count.toLocaleString()}</dd>
                    </div>
                  </dl>

                  <Show
                    when={hasCompute()}
                    fallback={
                      <p class="space-usage__scope">
                        {t("settings.usage.scope.deployment")} {scopeCost(answer(), "deployment")} ·{" "}
                        {t("settings.usage.scope.space")} {scopeCost(answer(), "space")}
                      </p>
                    }
                  >
                    <p class="space-usage__scope">
                      {t("settings.spaceUsage.kpi.modelSplit", {
                        deployment: scopeCost(answer(), "deployment"),
                        space: scopeCost(answer(), "space"),
                      })}
                    </p>
                    <p class="space-usage__scope">
                      {t(
                        props.isLocalDeployment
                          ? "settings.spaceUsage.kpi.computeRuntime"
                          : "settings.spaceUsage.kpi.computeSplit",
                        {
                          computers: formatMicroUsd(answer().compute_cost_micro_usd ?? 0),
                          runtime: formatComputeDuration(answer().compute_seconds ?? 0),
                        },
                      )}
                    </p>
                  </Show>

                  <Show when={answer().by_member?.length}>
                    <MemberSpend
                      rows={answer().by_member ?? []}
                      compute={hasCompute()}
                      local={props.isLocalDeployment === true}
                    />
                  </Show>

                  <Show when={(answer().by_model?.length ?? 0) > 0}>
                    <div class="space-usage__table-block">
                      <h4 class="space-usage__subtitle">{t("settings.usage.byModel.title")}</h4>
                      <div class="space-usage__table-wrap">
                        <table class="space-usage__table">
                          <thead>
                            <tr>
                              <th scope="col">{t("settings.usage.col.model")}</th>
                              <th scope="col">{t("settings.usage.col.scope")}</th>
                              <th scope="col" class="space-usage__num">
                                {t("settings.usage.col.calls")}
                              </th>
                              <th scope="col" class="space-usage__num">
                                {t("settings.usage.col.tokens")}
                              </th>
                              <th scope="col" class="space-usage__num">
                                {t("settings.usage.col.cost")}
                              </th>
                            </tr>
                          </thead>
                          <tbody>
                            <For each={answer().by_model}>
                              {(row) => (
                                <tr>
                                  <td class="mono" data-label={t("settings.usage.col.model")}>
                                    {row.model_name}
                                  </td>
                                  <td data-label={t("settings.usage.col.scope")}>
                                    <span class="badge">
                                      {t(
                                        `settings.usage.scope.${row.provider_scope}` as MessageKey,
                                      )}
                                    </span>
                                  </td>
                                  <td
                                    class="space-usage__num"
                                    data-label={t("settings.usage.col.calls")}
                                  >
                                    {row.calls.toLocaleString()}
                                  </td>
                                  <td
                                    class="space-usage__num"
                                    data-label={t("settings.usage.col.tokens")}
                                  >
                                    {tokenCount(totalTokens(row.usage))}
                                  </td>
                                  <td
                                    class="space-usage__num"
                                    data-label={t("settings.usage.col.cost")}
                                  >
                                    {formatCostCoverage(
                                      row.cost_micro_usd,
                                      row.unpriced_calls,
                                      row.calls,
                                    )}
                                    <Show when={row.unpriced_calls > 0}>
                                      <span class="caption">
                                        {t("usage.cost.unpriced", {
                                          count: row.unpriced_calls,
                                        })}
                                      </span>
                                    </Show>
                                  </td>
                                </tr>
                              )}
                            </For>
                          </tbody>
                        </table>
                      </div>
                    </div>
                  </Show>

                  <Show when={hasCompute() && (answer().by_computer?.length ?? 0) > 0}>
                    <div class="space-usage__table-block">
                      <h4 class="space-usage__subtitle">
                        {t("settings.spaceUsage.byComputer.title")}
                      </h4>
                      <p class="panel__note">{t("settings.spaceUsage.byComputer.hint")}</p>
                      <div class="space-usage__table-wrap">
                        <table class="space-usage__table">
                          <thead>
                            <tr>
                              <th scope="col">{t("settings.usage.col.computer")}</th>
                              <th scope="col">{t("settings.usage.col.owner")}</th>
                              <th scope="col" class="space-usage__num">
                                {t("settings.usage.col.runtime")}
                              </th>
                              <Show when={!props.isLocalDeployment}>
                                <th scope="col" class="space-usage__num">
                                  {t("settings.usage.col.cost")}
                                </th>
                              </Show>
                            </tr>
                          </thead>
                          <tbody>
                            <For each={answer().by_computer ?? []}>
                              {(row) => (
                                <tr>
                                  <td data-label={t("settings.usage.col.computer")}>
                                    <Show
                                      when={!row.deleted}
                                      fallback={
                                        <span>
                                          {t("settings.usage.deletedComputer", {
                                            name: row.computer_name,
                                          })}
                                        </span>
                                      }
                                    >
                                      <span>
                                        {row.is_default ? t("computer.space") : row.computer_name}
                                      </span>
                                      <Show when={row.is_default}>
                                        <span class="badge">{t("computer.default")}</span>
                                      </Show>
                                    </Show>
                                  </td>
                                  <td data-label={t("settings.usage.col.owner")}>{ownerOf(row)}</td>
                                  <td
                                    class="space-usage__num"
                                    data-label={t("settings.usage.col.runtime")}
                                  >
                                    {formatComputeDuration(row.seconds)}
                                  </td>
                                  <Show when={!props.isLocalDeployment}>
                                    <td
                                      class="space-usage__num"
                                      data-label={t("settings.usage.col.cost")}
                                    >
                                      {formatMicroUsd(row.cost_micro_usd)}
                                    </td>
                                  </Show>
                                </tr>
                              )}
                            </For>
                          </tbody>
                        </table>
                      </div>
                    </div>
                  </Show>
                </div>
              </details>
            </>
          )}
        </Show>

        {/* The credit balance and the unpriced-Model warning belong to the
            quota read, not to the period's usage summary: they stay visible
            when the period read is still loading or failed. */}
        <Show when={unpriced().length > 0}>
          <div class="space-usage__warning">
            <p class="panel__note">
              {t("settings.spaceUsage.unpricedWarning", {
                count: String(unpriced().length),
              })}
            </p>
            <button class="btn btn--quiet btn--sm" type="button" onClick={props.onOpenModels}>
              {t("settings.spaceUsage.openModels")}
            </button>
          </div>
        </Show>

        <Show when={credit()}>
          {(balance) => {
            const pct = () =>
              balance().granted_micro_usd > 0
                ? Math.min(
                    100,
                    Math.round((balance().spent_micro_usd / balance().granted_micro_usd) * 100),
                  )
                : 100;
            return (
              <div class="space-usage__credit">
                <div class="space-usage__credit-head">
                  <span class="space-usage__credit-title">
                    {t("settings.spaceUsage.credit.title")}
                  </span>
                  <span class="space-usage__meta">
                    {t("settings.spaceUsage.credit.remaining", {
                      remaining: formatMicroUsd(balance().remaining_micro_usd),
                    })}{" "}
                    ·{" "}
                    {t("settings.spaceUsage.credit.detail", {
                      spent: formatMicroUsd(balance().spent_micro_usd),
                      granted: formatMicroUsd(balance().granted_micro_usd),
                    })}
                  </span>
                </div>
                <div class="space-usage__meter" aria-hidden="true">
                  <div
                    class={`space-usage__meter-fill${balance().exhausted ? " space-usage__meter-fill--danger" : ""}`}
                    style={{ width: `${pct()}%` }}
                  />
                </div>
                <Show when={hasCompute() && !props.isLocalDeployment}>
                  <p class="space-usage__meta">
                    {t("settings.spaceUsage.credit.split", {
                      models: formatMicroUsd(balance().model_spent_micro_usd ?? 0),
                      computers: formatMicroUsd(balance().compute_spent_micro_usd ?? 0),
                    })}
                  </p>
                </Show>
                <Show when={balance().global_paused}>
                  <p class="panel__note space-usage__error">
                    {t("settings.models.deployment.paused")}
                  </p>
                </Show>
                <Show when={!balance().global_paused && balance().suspended}>
                  <p class="panel__note space-usage__error">
                    {t("settings.models.deployment.suspended")}
                  </p>
                </Show>
              </div>
            );
          }}
        </Show>

        <Show
          when={quotaReady()}
          fallback={
            <Show when={props.quotaStatus === "loading" || props.quotaStatus === "idle"}>
              <p class="rows__empty" role="status">
                {t("common.loading")}
              </p>
            </Show>
          }
        >
          <div class="space-usage__block">
            <div class="space-usage__block-head">
              <h3 class="space-usage__title">{t("settings.spaceUsage.defaultLimit.title")}</h3>
              <Show when={isOwner() && !editingDefault()}>
                <button
                  class="btn btn--quiet btn--sm"
                  type="button"
                  disabled={busy()}
                  onClick={startEditDefault}
                >
                  {t("settings.models.edit")}
                </button>
              </Show>
            </div>

            <Show
              when={isOwner() && editingDefault()}
              fallback={
                <>
                  <p class="space-usage__limit-value">
                    {defaultLimit() != null
                      ? formatMicroUsd(defaultLimit() ?? 0)
                      : t("settings.spaceUsage.mode.unlimited")}
                  </p>
                  <Show when={!isOwner()}>
                    <p class="field__hint">{t("settings.spaceUsage.defaultLimit.ownerOnly")}</p>
                  </Show>
                </>
              }
            >
              <form
                class="space-usage__form"
                onSubmit={(event) => {
                  event.preventDefault();
                  void saveDefaultLimit();
                }}
              >
                <Show when={!armedClearDefault()}>
                  <label class="space-usage__field">
                    <span class="space-usage__field-label">
                      {t("settings.spaceUsage.input.label")}
                    </span>
                    <input
                      class="input space-usage__input"
                      type="text"
                      inputmode="decimal"
                      name="default_quota_usd"
                      aria-label={t("settings.spaceUsage.input.label")}
                      aria-invalid={defaultError() ? "true" : undefined}
                      aria-describedby={defaultHintId}
                      placeholder="0.00"
                      value={defaultDraft()}
                      disabled={busy()}
                      onInput={(event) => {
                        setDefaultDraft(event.currentTarget.value);
                        setDefaultError(null);
                      }}
                    />
                  </label>
                  <p
                    id={defaultHintId}
                    class={defaultError() ? "field__error" : "field__hint"}
                    role={defaultError() ? "alert" : undefined}
                  >
                    {defaultError() ?? t("settings.spaceUsage.defaultLimit.hint")}
                  </p>
                  <div class="space-usage__actions">
                    <button
                      class="btn btn--quiet"
                      type="button"
                      disabled={busy()}
                      onClick={cancelEditDefault}
                    >
                      {t("common.cancel")}
                    </button>
                    <button
                      class="btn btn--primary"
                      type="submit"
                      disabled={busy() || armedClearDefault()}
                    >
                      {t("settings.spaceUsage.defaultLimit.save")}
                    </button>
                  </div>
                </Show>
                <Show when={defaultLimit() != null}>
                  <div class="space-usage__remove">
                    <InlineConfirm
                      armed={armedClearDefault()}
                      tone="neutral"
                      label={t("settings.spaceUsage.defaultLimit.clear")}
                      confirmLabel={t("settings.spaceUsage.clearConfirm")}
                      hint={
                        defaultMemberNames() === ""
                          ? t("settings.spaceUsage.defaultLimit.clearHint")
                          : t("settings.spaceUsage.defaultLimit.clearMembers", {
                              names: defaultMemberNames(),
                            })
                      }
                      disabled={busy()}
                      onArm={() => {
                        if (!busy()) setArmedClearDefault(true);
                      }}
                      onCancel={() => setArmedClearDefault(false)}
                      onConfirm={clearDefaultLimit}
                    />
                  </div>
                </Show>
              </form>
            </Show>
          </div>

          <div class="space-usage__block">
            <div class="space-usage__block-head">
              <h3 class="space-usage__title">{t("settings.spaceUsage.members.title")}</h3>
              <span class="space-usage__meta">{monthLabel(props.quota?.month_key)}</span>
            </div>

            <Show
              when={members().length > 0}
              fallback={<p class="rows__empty">{t("settings.spaceUsage.members.none")}</p>}
            >
              <div class="space-usage__table-wrap">
                <table class="space-usage__table space-usage__table--members">
                  <thead>
                    <tr>
                      <th scope="col">{t("settings.spaceUsage.members.member")}</th>
                      <th scope="col" class="space-usage__num">
                        {t("settings.spaceUsage.members.monthSpend")}
                      </th>
                      <th scope="col" class="space-usage__num">
                        {t("settings.spaceUsage.members.limit")}
                      </th>
                      <th scope="col">
                        <span class="space-usage__sr-only">
                          {t("host.admin.credits.col.actions")}
                        </span>
                      </th>
                    </tr>
                  </thead>
                  <tbody>
                    <For each={members()}>
                      {(row) => {
                        let modeInput: HTMLSelectElement | undefined;
                        const editing = () => canEditMember(row) && editingMember() === row.user_id;
                        const periodRow = () => summaryMembers().get(row.user_id);
                        return (
                          <>
                            <tr>
                              <td class="space-usage__member-cell">
                                <span class="space-usage__member">
                                  <span>{row.display_name}</span>
                                  <span class="badge">{roleLabel(row.role)}</span>
                                </span>
                                <Show when={periodRow() && props.period !== "month"}>
                                  <span class="space-usage__member-sub">
                                    {t("settings.spaceUsage.members.periodNote", {
                                      period: t(periodLabel(props.period)),
                                      spend: formatCostCoverage(
                                        periodRow()?.period_spent_micro_usd ?? 0,
                                        periodRow()?.unpriced_calls ?? 0,
                                        periodRow()?.calls ?? 0,
                                      ),
                                    })}
                                  </span>
                                </Show>
                              </td>
                              <td
                                class="space-usage__num"
                                data-label={t("settings.spaceUsage.members.monthSpend")}
                              >
                                {/* Calls from a week or all time cannot describe this month's cap. */}
                                {props.period === "month"
                                  ? formatCostCoverage(
                                      row.month_spent_micro_usd,
                                      periodRow()?.unpriced_calls ?? 0,
                                      periodRow()?.calls ?? 0,
                                    )
                                  : formatMicroUsd(row.month_spent_micro_usd)}
                              </td>
                              <td
                                class="space-usage__num"
                                data-label={t("settings.spaceUsage.members.limit")}
                              >
                                <Show
                                  when={editing()}
                                  fallback={
                                    <span class="space-usage__limit-cell">
                                      <span>
                                        {row.effective_limit_micro_usd != null
                                          ? formatMicroUsd(row.effective_limit_micro_usd)
                                          : t("settings.spaceUsage.mode.unlimited")}
                                      </span>
                                      <Show when={row.mode !== "unlimited"}>
                                        <span class="badge">{t(modeLabel(row.mode))}</span>
                                      </Show>
                                    </span>
                                  }
                                >
                                  <span class="space-usage__editor">
                                    <select
                                      ref={modeInput}
                                      class="input input--sm"
                                      name={`member_quota_mode_${row.user_id}`}
                                      aria-label={t("settings.spaceUsage.members.limit")}
                                      value={memberMode()}
                                      disabled={busy() || armedClearMember() === row.user_id}
                                      onChange={(event) => {
                                        setMemberMode(event.currentTarget.value as MemberQuotaMode);
                                        setMemberError(null);
                                      }}
                                    >
                                      <option value="default">{defaultModeLabel()}</option>
                                      <option value="custom">
                                        {t("settings.spaceUsage.mode.custom")}
                                      </option>
                                      <option value="unlimited">
                                        {t("settings.spaceUsage.mode.unlimited")}
                                      </option>
                                    </select>
                                    <Show when={memberMode() === "custom"}>
                                      <span class="space-usage__sr-only" id={memberHintId}>
                                        {t("settings.spaceUsage.input.hint")}
                                      </span>
                                      <input
                                        class="input input--sm space-usage__input"
                                        type="text"
                                        name={`member_quota_usd_${row.user_id}`}
                                        aria-label={t("settings.spaceUsage.members.limit")}
                                        aria-invalid={memberError() ? "true" : undefined}
                                        aria-describedby={memberHintId}
                                        inputmode="decimal"
                                        placeholder="0.00"
                                        value={memberDraft()}
                                        disabled={busy()}
                                        onInput={(event) => {
                                          setMemberDraft(event.currentTarget.value);
                                          setMemberError(null);
                                        }}
                                      />
                                    </Show>
                                    <Show when={memberError()}>
                                      <span class="panel__note space-usage__error" role="alert">
                                        {memberError()}
                                      </span>
                                    </Show>
                                  </span>
                                </Show>
                              </td>
                              <td
                                class={`space-usage__row-actions${editing() ? " space-usage__row-actions--editing" : ""}`}
                              >
                                <Show when={canEditMember(row) && !editing()}>
                                  <button
                                    class="btn btn--ghost btn--sm"
                                    type="button"
                                    disabled={busy()}
                                    aria-label={t("settings.spaceUsage.members.editNamed", {
                                      name: row.display_name,
                                    })}
                                    onClick={() => startEditMember(row)}
                                  >
                                    {t("settings.models.edit")}
                                  </button>
                                </Show>
                                <Show when={editing() && armedClearMember() !== row.user_id}>
                                  <div class="space-usage__actions">
                                    <button
                                      class="btn btn--quiet btn--sm"
                                      type="button"
                                      disabled={busy()}
                                      onClick={cancelEditMember}
                                    >
                                      {t("common.cancel")}
                                    </button>
                                    <button
                                      class="btn btn--primary btn--sm"
                                      type="button"
                                      disabled={busy() || armedClearMember() === row.user_id}
                                      onClick={() => void saveMemberLimit(row)}
                                    >
                                      {t("common.save")}
                                    </button>
                                  </div>
                                </Show>
                              </td>
                            </tr>
                            <Show when={editing()}>
                              <tr
                                class="space-usage__confirm-row"
                                hidden={armedClearMember() !== row.user_id}
                              >
                                <td colspan="4" class="space-usage__confirm-cell">
                                  <InlineConfirm
                                    armed={armedClearMember() === row.user_id}
                                    hiddenTrigger
                                    tone="neutral"
                                    label={t("settings.spaceUsage.defaultLimit.clear")}
                                    confirmLabel={t("settings.spaceUsage.clearConfirm")}
                                    hint={t("settings.spaceUsage.member.clearHint", {
                                      name: row.display_name,
                                    })}
                                    disabled={busy()}
                                    onArm={() => setArmedClearMember(row.user_id)}
                                    onCancel={() => setArmedClearMember(null)}
                                    fallback={() => modeInput}
                                    onConfirm={() =>
                                      writeMemberLimit(row.user_id, memberMode(), null)
                                    }
                                  />
                                </td>
                              </tr>
                            </Show>
                          </>
                        );
                      }}
                    </For>
                  </tbody>
                </table>
              </div>
            </Show>
          </div>
        </Show>
      </section>
    </Show>
  );
}
