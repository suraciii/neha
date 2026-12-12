import { createEffect, createSignal, For, Show } from "solid-js";
import type {
  Account,
  ComputerUsageRow,
  MemberQuotaMode,
  MemberUsageRow,
  SpaceQuotaGetResult,
  UsagePeriod,
  UsageSummaryResult,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { tokenCount } from "@/shared/lib/format";
import {
  formatComputeDuration,
  formatCostCoverage,
  formatMicroUsd,
  microUsdToInput,
  parseUsdInputToMicroUsd,
  totalTokens,
} from "@/shared/lib/usage";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import type { SettingsReadStatus } from "../../model/store";

const PERIODS: UsagePeriod[] = ["today", "days7", "month", "days30", "all"];

function periodLabel(period: UsagePeriod): MessageKey {
  return `settings.usage.period.${period}` as MessageKey;
}

function roleLabel(role: string): MessageKey {
  if (role === "owner") return "settings.people.role.owner";
  if (role === "admin") return "settings.people.role.admin";
  return "settings.people.role.member";
}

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
  const isOwner = () => props.account.role === "owner";
  const [defaultDraft, setDefaultDraft] = createSignal("");
  const [editingMember, setEditingMember] = createSignal<string | null>(null);
  const [memberMode, setMemberMode] = createSignal<MemberQuotaMode>("default");
  const [memberDraft, setMemberDraft] = createSignal("");
  const [feedback, setFeedback] = createSignal<string | null>(null);
  const [validationError, setValidationError] = createSignal<string | null>(null);
  const [armedClearDefault, setArmedClearDefault] = createSignal(false);

  createEffect(
    () => props.shown,
    (shown) => {
      if (!shown) setArmedClearDefault(false);
    },
  );

  createEffect(
    () => props.quota?.default_monthly_limit_micro_usd,
    (limit) => {
      setDefaultDraft(limit == null ? "" : microUsdToInput(limit));
    },
  );

  const credit = () => props.quota?.deployment_credit ?? props.summary?.deployment_credit ?? null;
  // The Control Plane now names a Computer's owner; an older answer omits the
  // field, so the row still reads from the Member list when it can.
  type ComputerRow = ComputerUsageRow & {
    owner_name?: string | null;
    owner_user_id?: string | null;
  };
  const memberNames = () =>
    Object.fromEntries(
      (props.summary?.by_member ?? []).map((row) => [row.user_id, row.display_name]),
    );
  const ownerOf = (row: ComputerRow): string => {
    const named = row.owner_name?.trim();
    if (named) return named;
    const id = row.owner_user_id;
    if (!id) return "—";
    return memberNames()[id] ?? id;
  };
  // Compute stays out of a Space that neither runs Hosted Computers nor holds
  // any Compute history, so an empty block never implies a charge.
  const hasCompute = () => {
    const summary = props.summary;
    if (props.computeSupported) return true;
    if (summary == null) return false;
    return (
      (summary.compute_cost_micro_usd ?? 0) > 0 ||
      (summary.compute_seconds ?? 0) > 0 ||
      (summary.compute_sessions ?? 0) > 0
    );
  };
  const computeSeconds = () => props.summary?.compute_seconds ?? 0;
  const computeCost = () => props.summary?.compute_cost_micro_usd ?? 0;
  const unpriced = () =>
    props.quota?.unpriced_space_models ?? props.summary?.unpriced_space_models ?? [];
  const members = () => {
    const quotaRows = props.quota?.members ?? [];
    const summaryRows = props.summary?.by_member ?? [];
    if (quotaRows.length === 0) return summaryRows;
    if (summaryRows.length === 0) return quotaRows;
    const summaryByUser = new Map(summaryRows.map((row) => [row.user_id, row]));
    return quotaRows.map((quotaRow) => {
      const periodRow = summaryByUser.get(quotaRow.user_id);
      if (!periodRow) return quotaRow;
      return {
        ...periodRow,
        mode: quotaRow.mode,
        effective_limit_micro_usd: quotaRow.effective_limit_micro_usd,
        exhausted: quotaRow.exhausted,
        month_spent_micro_usd: quotaRow.month_spent_micro_usd,
      };
    });
  };

  function canEditMember(row: MemberUsageRow): boolean {
    if (isOwner()) return true;
    return row.role === "member";
  }

  function startEditMember(row: MemberUsageRow) {
    setValidationError(null);
    setFeedback(null);
    setEditingMember(row.user_id);
    setMemberMode(row.mode);
    setMemberDraft(
      row.mode === "custom" && row.effective_limit_micro_usd != null
        ? microUsdToInput(row.effective_limit_micro_usd)
        : "",
    );
  }

  async function saveDefaultLimit() {
    setValidationError(null);
    setFeedback(null);
    const raw = defaultDraft().trim();
    if (raw === "") {
      if (await props.onSetDefaultLimit(null)) {
        setFeedback(t("settings.spaceUsage.defaultLimit.saved"));
      }
      return;
    }
    const parsed = parseUsdInputToMicroUsd(raw);
    if (parsed === null) {
      setValidationError(t("settings.spaceUsage.invalidUsd"));
      return;
    }
    if (await props.onSetDefaultLimit(parsed)) {
      setFeedback(t("settings.spaceUsage.defaultLimit.saved"));
    }
  }

  async function clearDefaultLimit() {
    setValidationError(null);
    setFeedback(null);
    if (await props.onSetDefaultLimit(null)) {
      setArmedClearDefault(false);
      setDefaultDraft("");
      setFeedback(t("settings.spaceUsage.defaultLimit.saved"));
    }
  }

  async function saveMemberLimit(userId: string) {
    setValidationError(null);
    setFeedback(null);
    const mode = memberMode();
    let micro: number | null = null;
    if (mode === "custom") {
      micro = parseUsdInputToMicroUsd(memberDraft());
      if (micro === null) {
        setValidationError(t("settings.spaceUsage.invalidUsd"));
        return;
      }
    }
    if (await props.onSetMemberLimit(userId, mode, micro)) {
      setEditingMember(null);
      setFeedback(t("settings.spaceUsage.memberSaved"));
    }
  }

  // The Monthly limit column also shows this month's merged (Models +
  // Computers) spend, because the quota it edits is enforced against it.
  function limitCell(row: MemberUsageRow) {
    return (
      <td class="usage-num">
        <Show
          when={editingMember() === row.user_id}
          fallback={
            <span>
              <Show when={hasCompute()}>
                <span class="usage-cell__sub">{formatMicroUsd(row.month_spent_micro_usd)} / </span>
              </Show>
              {row.effective_limit_micro_usd != null
                ? formatMicroUsd(row.effective_limit_micro_usd)
                : t("settings.spaceUsage.mode.unlimited")}{" "}
              <span class="badge">{t(`settings.spaceUsage.mode.${row.mode}` as MessageKey)}</span>
            </span>
          }
        >
          <div class="usage-inline-form">
            <select
              class="input input--sm"
              name={`member_quota_mode_${row.user_id}`}
              aria-label={t("settings.spaceUsage.members.limit")}
              value={memberMode()}
              disabled={props.busy}
              onChange={(event) => setMemberMode(event.currentTarget.value as MemberQuotaMode)}
            >
              <option value="default">{t("settings.spaceUsage.mode.default")}</option>
              <option value="unlimited">{t("settings.spaceUsage.mode.unlimited")}</option>
              <option value="custom">{t("settings.spaceUsage.mode.custom")}</option>
            </select>
            <Show when={memberMode() === "custom"}>
              <input
                class="input input--sm usage-usd-input"
                type="text"
                name={`member_quota_usd_${row.user_id}`}
                aria-label={t("settings.spaceUsage.members.limit")}
                inputmode="decimal"
                placeholder="0.00"
                value={memberDraft()}
                disabled={props.busy}
                onInput={(event) => setMemberDraft(event.currentTarget.value)}
              />
            </Show>
          </div>
        </Show>
      </td>
    );
  }

  function memberActionsCell(row: MemberUsageRow) {
    return (
      <td>
        <Show when={canEditMember(row)}>
          <Show
            when={editingMember() === row.user_id}
            fallback={
              <button
                class="btn btn--ghost btn--sm"
                type="button"
                disabled={props.busy}
                onClick={() => startEditMember(row)}
              >
                {t("settings.models.edit")}
              </button>
            }
          >
            <div class="usage-inline-form">
              <button
                class="btn btn--quiet btn--sm"
                type="button"
                disabled={props.busy}
                onClick={() => setEditingMember(null)}
              >
                {t("common.cancel")}
              </button>
              <button
                class="btn btn--primary btn--sm"
                type="button"
                disabled={props.busy}
                onClick={() => void saveMemberLimit(row.user_id)}
              >
                {t("common.save")}
              </button>
            </div>
          </Show>
        </Show>
      </td>
    );
  }

  return (
    <Show when={props.shown}>
      <section class="settings-section usage-section">
        <h2 class="settings-section__title">{t("settings.spaceUsage.title")}</h2>
        <p class="settings-section__meta">{t("settings.spaceUsage.hint")}</p>

        <SegmentedControl<UsagePeriod>
          class="usage-periods"
          label={t("settings.spaceUsage.title")}
          value={props.period}
          disabled={props.summaryStatus === "loading"}
          items={PERIODS.map((period) => ({
            value: period,
            label: t(periodLabel(period)),
          }))}
          onChange={(period) => void props.onPeriod(period)}
        />

        <Show when={feedback()}>
          <p class="panel__note" role="status">
            {feedback()}
          </p>
        </Show>
        <Show when={validationError()}>
          <p class="panel__note usage-quota__warn" role="alert">
            {validationError()}
          </p>
        </Show>

        <Show when={props.summaryStatus === "error" || props.quotaStatus === "error"}>
          <div class="panel__foot panel__foot--end">
            <p class="panel__note">{t("settings.read.error")}</p>
            <button class="btn btn--quiet" type="button" onClick={() => void props.onRefresh()}>
              {t("common.retry")}
            </button>
          </div>
        </Show>

        <Show when={credit()}>
          {(c) => {
            const pct = () =>
              c().granted_micro_usd > 0
                ? Math.min(100, Math.round((c().spent_micro_usd / c().granted_micro_usd) * 100))
                : 100;
            return (
              <div class="usage-quota">
                <div class="usage-quota__head">
                  <span class="usage-quota__title">{t("settings.spaceUsage.credit.title")}</span>
                  <span class="usage-quota__meta">
                    {t("settings.spaceUsage.credit.remaining", {
                      remaining: formatMicroUsd(c().remaining_micro_usd),
                    })}{" "}
                    ·{" "}
                    {t("settings.spaceUsage.credit.detail", {
                      spent: formatMicroUsd(c().spent_micro_usd),
                      granted: formatMicroUsd(c().granted_micro_usd),
                    })}
                  </span>
                </div>
                <div class="usage-meter" aria-hidden="true">
                  <div
                    class={`usage-meter__fill${c().exhausted ? " usage-meter__fill--danger" : ""}`}
                    style={{ width: `${pct()}%` }}
                  />
                </div>
                <Show when={hasCompute() && !props.isLocalDeployment}>
                  <p class="panel__note">
                    {t("settings.spaceUsage.credit.split", {
                      models: formatMicroUsd(c().model_spent_micro_usd ?? 0),
                      computers: formatMicroUsd(c().compute_spent_micro_usd ?? 0),
                    })}
                  </p>
                </Show>
                <Show when={c().global_paused}>
                  <p class="panel__note usage-quota__warn">
                    {t("settings.models.deployment.paused")}
                  </p>
                </Show>
                <Show when={!c().global_paused && c().suspended}>
                  <p class="panel__note usage-quota__warn">
                    {t("settings.models.deployment.suspended")}
                  </p>
                </Show>
              </div>
            );
          }}
        </Show>

        <Show when={props.summary}>
          {(summary) => (
            <div class="usage-kpis">
              <div class="usage-kpi">
                <span class="usage-kpi__label">{t("settings.usage.kpi.cost")}</span>
                <span class="usage-kpi__value">
                  {formatCostCoverage(
                    summary().total_cost_micro_usd,
                    summary().unpriced_calls,
                    summary().call_count,
                  )}
                </span>
                <Show
                  when={hasCompute()}
                  fallback={
                    <span class="usage-kpi__sub">
                      {t("settings.usage.scope.deployment")}{" "}
                      {formatCostCoverage(
                        summary().deployment_cost_micro_usd,
                        summary().unpriced_calls,
                        summary().call_count,
                      )}{" "}
                      · {t("settings.usage.scope.space")}{" "}
                      {formatCostCoverage(
                        summary().space_owned_cost_micro_usd,
                        summary().unpriced_calls,
                        summary().call_count,
                      )}
                    </span>
                  }
                >
                  <span class="usage-kpi__sub">
                    {t("settings.spaceUsage.kpi.modelSplit", {
                      deployment: formatCostCoverage(
                        summary().deployment_cost_micro_usd,
                        summary().unpriced_calls,
                        summary().call_count,
                      ),
                      space: formatCostCoverage(
                        summary().space_owned_cost_micro_usd,
                        summary().unpriced_calls,
                        summary().call_count,
                      ),
                    })}
                  </span>
                  <span class="usage-kpi__sub">
                    {t(
                      props.isLocalDeployment
                        ? "settings.spaceUsage.kpi.computeRuntime"
                        : "settings.spaceUsage.kpi.computeSplit",
                      {
                        computers: formatMicroUsd(computeCost()),
                        runtime: formatComputeDuration(computeSeconds()),
                      },
                    )}
                  </span>
                </Show>
              </div>
              <div class="usage-kpi">
                <span class="usage-kpi__label">{t("settings.usage.kpi.cacheSavings")}</span>
                <span class="usage-kpi__value">
                  {formatMicroUsd(summary().cache_savings_micro_usd)}
                </span>
              </div>
              <div class="usage-kpi">
                <span class="usage-kpi__label">{t("settings.usage.kpi.tokens")}</span>
                <span class="usage-kpi__value">{tokenCount(totalTokens(summary().usage))}</span>
              </div>
              <div class="usage-kpi">
                <span class="usage-kpi__label">{t("settings.usage.kpi.runs")}</span>
                <span class="usage-kpi__value">{summary().run_count.toLocaleString()}</span>
              </div>
            </div>
          )}
        </Show>

        <Show when={unpriced().length > 0}>
          <div class="usage-warning">
            <p class="panel__note">
              {t("settings.spaceUsage.unpricedWarning", { count: String(unpriced().length) })}
            </p>
            <button class="btn btn--quiet" type="button" onClick={props.onOpenModels}>
              {t("settings.spaceUsage.openModels")}
            </button>
          </div>
        </Show>

        <div class="usage-block">
          <h3 class="usage-block__title">{t("settings.spaceUsage.defaultLimit.title")}</h3>
          <p class="field__hint">{t("settings.spaceUsage.defaultLimit.hint")}</p>
          <Show
            when={isOwner()}
            fallback={
              <p class="usage-quota__meta">
                {props.quota?.default_monthly_limit_micro_usd != null
                  ? formatMicroUsd(props.quota.default_monthly_limit_micro_usd)
                  : t("settings.spaceUsage.defaultLimit.placeholder")}
              </p>
            }
          >
            <div class="usage-inline-form">
              <input
                class="input usage-usd-input"
                type="text"
                inputmode="decimal"
                aria-label={t("settings.spaceUsage.defaultLimit.title")}
                placeholder={t("settings.spaceUsage.defaultLimit.placeholder")}
                value={defaultDraft()}
                disabled={props.busy}
                onInput={(event) => setDefaultDraft(event.currentTarget.value)}
              />
              <button
                class="btn btn--primary"
                type="button"
                disabled={props.busy}
                onClick={() => void saveDefaultLimit()}
              >
                {t("settings.spaceUsage.defaultLimit.save")}
              </button>
              <Show when={props.quota?.default_monthly_limit_micro_usd != null}>
                <InlineConfirm
                  armed={armedClearDefault()}
                  tone="neutral"
                  label={t("settings.spaceUsage.defaultLimit.clear")}
                  confirmLabel={t("settings.spaceUsage.defaultLimit.clear")}
                  hint={t("settings.spaceUsage.defaultLimit.clearHint")}
                  disabled={props.busy}
                  onArm={() => setArmedClearDefault(true)}
                  onCancel={() => setArmedClearDefault(false)}
                  onConfirm={clearDefaultLimit}
                />
              </Show>
            </div>
          </Show>
        </div>

        <Show when={members().length > 0}>
          <div class="usage-block">
            <h3 class="usage-block__title">
              {t("settings.spaceUsage.members.title", {
                month: props.quota?.month_key ?? "",
              })}
            </h3>
            <div class="usage-table-wrap">
              <table class="usage-table">
                <thead>
                  <tr>
                    <th scope="col">{t("settings.spaceUsage.members.member")}</th>
                    <Show
                      when={hasCompute()}
                      fallback={
                        <>
                          <th scope="col" class="usage-num">
                            {t("settings.spaceUsage.members.periodSpend")}
                          </th>
                          <th scope="col" class="usage-num">
                            {t("settings.spaceUsage.members.monthSpend")}
                          </th>
                        </>
                      }
                    >
                      <th scope="col" class="usage-num">
                        {t("settings.spaceUsage.members.models")}
                      </th>
                      <th scope="col" class="usage-num">
                        {t("settings.spaceUsage.members.computers")}
                      </th>
                      <th scope="col" class="usage-num">
                        {t("settings.spaceUsage.members.total")}
                      </th>
                    </Show>
                    <th scope="col" class="usage-num">
                      {t(
                        hasCompute()
                          ? "settings.spaceUsage.members.monthly"
                          : "settings.spaceUsage.members.limit",
                      )}
                    </th>
                    <th scope="col">{t("host.admin.credits.col.actions")}</th>
                  </tr>
                </thead>
                <tbody>
                  <For each={members()}>
                    {(row) => (
                      <tr>
                        <td>
                          <span>{row.display_name}</span>{" "}
                          <span class="badge">{t(roleLabel(row.role))}</span>
                        </td>
                        <Show
                          when={hasCompute()}
                          fallback={
                            <>
                              <td class="usage-num">
                                {formatCostCoverage(
                                  row.period_spent_micro_usd,
                                  row.unpriced_calls,
                                  row.calls,
                                )}
                              </td>
                              <td class="usage-num">{formatMicroUsd(row.month_spent_micro_usd)}</td>
                            </>
                          }
                        >
                          <td class="usage-num">
                            {formatCostCoverage(
                              Math.max(
                                0,
                                row.period_spent_micro_usd - (row.compute_cost_micro_usd ?? 0),
                              ),
                              row.unpriced_calls,
                              row.calls,
                            )}
                          </td>
                          <td class="usage-num">
                            <Show
                              when={!props.isLocalDeployment}
                              fallback={formatComputeDuration(row.compute_seconds ?? 0)}
                            >
                              {formatMicroUsd(row.compute_cost_micro_usd ?? 0)}
                              <Show when={(row.compute_seconds ?? 0) > 0}>
                                <span class="usage-cell__sub">
                                  {formatComputeDuration(row.compute_seconds ?? 0)}
                                </span>
                              </Show>
                            </Show>
                          </td>
                          <td class="usage-num">
                            {formatCostCoverage(
                              row.period_spent_micro_usd,
                              row.unpriced_calls,
                              row.calls,
                            )}
                          </td>
                        </Show>
                        {limitCell(row)}
                        {memberActionsCell(row)}
                      </tr>
                    )}
                  </For>
                </tbody>
              </table>
            </div>
          </div>
        </Show>

        <Show when={(props.summary?.by_model.length ?? 0) > 0}>
          <div class="usage-block">
            <h3 class="usage-block__title">{t("settings.usage.byModel.title")}</h3>
            <div class="usage-table-wrap">
              <table class="usage-table">
                <thead>
                  <tr>
                    <th scope="col">{t("settings.usage.col.model")}</th>
                    <th scope="col">{t("settings.usage.col.scope")}</th>
                    <th scope="col" class="usage-num">
                      {t("settings.usage.col.calls")}
                    </th>
                    <th scope="col" class="usage-num">
                      {t("settings.usage.col.tokens")}
                    </th>
                    <th scope="col" class="usage-num">
                      {t("settings.usage.col.cost")}
                    </th>
                  </tr>
                </thead>
                <tbody>
                  <For each={props.summary?.by_model ?? []}>
                    {(row) => (
                      <tr>
                        <td class="mono">{row.model_name}</td>
                        <td>
                          <span class="badge">
                            {t(`settings.usage.scope.${row.provider_scope}` as MessageKey)}
                          </span>
                        </td>
                        <td class="usage-num">{row.calls.toLocaleString()}</td>
                        <td class="usage-num">{tokenCount(totalTokens(row.usage))}</td>
                        <td class="usage-num">
                          {formatCostCoverage(row.cost_micro_usd, row.unpriced_calls, row.calls)}
                          <Show when={row.unpriced_calls > 0}>
                            <span class="caption">
                              {t("usage.cost.unpriced", { count: row.unpriced_calls })}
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

        <Show when={hasCompute() && (props.summary?.by_computer?.length ?? 0) > 0}>
          <div class="usage-block">
            <h3 class="usage-block__title">{t("settings.spaceUsage.byComputer.title")}</h3>
            <p class="panel__note">{t("settings.spaceUsage.byComputer.hint")}</p>
            <div class="usage-table-wrap">
              <table class="usage-table">
                <thead>
                  <tr>
                    <th scope="col">{t("settings.usage.col.computer")}</th>
                    <th scope="col">{t("settings.usage.col.owner")}</th>
                    <th scope="col" class="usage-num">
                      {t("settings.usage.col.runtime")}
                    </th>
                    <Show when={!props.isLocalDeployment}>
                      <th scope="col" class="usage-num">
                        {t("settings.usage.col.cost")}
                      </th>
                    </Show>
                  </tr>
                </thead>
                <tbody>
                  <For each={props.summary?.by_computer ?? []}>
                    {(row) => (
                      <tr>
                        <td>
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
                            <span>{row.is_default ? t("computer.space") : row.computer_name}</span>
                            <Show when={row.is_default}>
                              <span class="badge">{t("computer.default")}</span>
                            </Show>
                          </Show>
                        </td>
                        <td data-label={t("settings.usage.col.owner")}>{ownerOf(row)}</td>
                        <td class="usage-num">{formatComputeDuration(row.seconds)}</td>
                        <Show when={!props.isLocalDeployment}>
                          <td class="usage-num">{formatMicroUsd(row.cost_micro_usd)}</td>
                        </Show>
                      </tr>
                    )}
                  </For>
                </tbody>
              </table>
            </div>
          </div>
        </Show>
      </section>
    </Show>
  );
}
