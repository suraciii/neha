import { createEffect, createMemo, createSignal, createUniqueId, For, Show } from "solid-js";
import UsageCounts from "@/entities/usage";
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
import {
  formatComputeDuration,
  formatCostCoverage,
  formatMicroUsd,
  hasUsage,
  microUsdToInput,
  parseUsdInputToMicroUsd,
  scopeCoverage,
} from "@/shared/lib/usage";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import CreditSupportLink from "@/shared/ui/CreditSupportLink";
import Disclosure from "@/shared/ui/Disclosure";
import EmptyState from "@/shared/ui/EmptyState";
import { Input, Select } from "@/shared/ui/Field";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import Meter from "@/shared/ui/Meter";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import { LoadingState } from "@/shared/ui/Spinner";
import type { SettingsReadStatus } from "../../model/store";
import type { SettingsSectionHead } from "../SettingsDialog";
import UsageBill, { type UsageBillFact, type UsageBillSource } from "./UsageBill";
import UsageLedger, { type UsageLedgerRow } from "./UsageLedger";
import UsagePeriodPicker from "./UsagePeriodPicker";
import type { UsageModelPrice } from "./usagePrice";
import { computerUsageRows, modelUsageRows } from "./usageRows";
import "./SpaceUsageSection.css";

function periodLabel(period: UsagePeriod): MessageKey {
  return `settings.usage.period.${period}` as MessageKey;
}

function modeLabel(mode: MemberQuotaMode): MessageKey {
  return `settings.spaceUsage.mode.${mode}` as MessageKey;
}

function sessionsLabel(count: number): string {
  return t(
    count === 1 ? "settings.usage.compute.sessions.one" : "settings.usage.compute.sessions",
    { count },
  );
}

function scopeCost(answer: UsageSummaryResult, scope: "space" | "deployment") {
  const { calls, unpriced } = scopeCoverage(answer, scope);
  const amount =
    scope === "space" ? answer.space_owned_cost_micro_usd : answer.deployment_cost_micro_usd;
  return formatCostCoverage(amount, unpriced, calls);
}

// The server marks only a row it knows has left the current membership. An
// absent flag is not "former": an older server, a roster that has not caught a
// new Member, or a period before the roster all stay named rather than guessed.
function formerFlag(row: MemberUsageRow): boolean {
  return row.former === true;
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

type Dimension = "member" | "model" | "computer";

const DIMENSION_ORDER: Dimension[] = ["member", "model", "computer"];
const DIMENSION_LABEL: Record<Dimension, MessageKey> = {
  member: "settings.spaceUsage.members.tab",
  model: "settings.usage.byModel.title",
  computer: "settings.spaceUsage.byComputer.title",
};

// Space Usage & Limits is the Owner's and Admin's bill: the Space's estimated
// cost first, then who or what it belongs to, then the monthly limits it
// enforces. A period change never leaves the previous period's figures under
// the new choice, and a quota edit is only offered after the quota read
// succeeded.
export default function SpaceUsageSection(props: {
  shown: boolean;
  modelPrice?: UsageModelPrice;
  /** Declares the period control in the Settings head instead of the pane. */
  onHead?: (head: SettingsSectionHead | null) => void;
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
  const [dimension, setDimension] = createSignal<Dimension>("member");
  const head = createMemo<SettingsSectionHead | null>(() =>
    props.onHead && props.shown
      ? {
          action: (
            <UsagePeriodPicker
              period={props.period}
              disabled={props.summaryStatus === "loading"}
              onPeriod={props.onPeriod}
            />
          ),
        }
      : null,
  );
  createEffect(
    () => (props.shown ? head() : null),
    (value) => {
      props.onHead?.(value);
    },
  );
  createEffect(
    () => props.onHead,
    (onHead) => (onHead ? () => onHead(null) : undefined),
  );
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
    // A failed same-period retry keeps the figures of the answer that already
    // landed; the retry row says the refresh failed. A different period never
    // lends its numbers to the chosen one.
    if (props.summaryStatus === "idle" || answer == null) {
      return null;
    }
    return answer.period === props.period ? answer : null;
  };
  const awaitingSummary = () =>
    props.summaryStatus !== "error" &&
    summary() == null &&
    (props.summaryStatus !== "ready" || props.summary != null);

  const summaryMembers = createMemo(
    () => new Map((summary()?.by_member ?? []).map((row) => [row.user_id, row])),
  );
  // The server marks a departed spender on the period summary. The quota read
  // is a second authoritative source for the same fact: a new Space omits them
  // there, while an older Space sends no marker at all. Neither path infers
  // "former" from a roster that simply has not listed someone.
  const formerMemberIds = createMemo(
    () =>
      new Set(
        (summary()?.by_member ?? []).filter((row) => row.former === true).map((row) => row.user_id),
      ),
  );
  const members = () =>
    quotaReady()
      ? (props.quota?.members ?? []).filter(
          (row) => row.former !== true && !formerMemberIds().has(row.user_id),
        )
      : [];
  const memberNames = createMemo(() => {
    const names = new Map<string, string>();
    for (const row of members()) names.set(row.user_id, row.display_name);
    for (const row of summary()?.by_member ?? []) {
      if (!names.has(row.user_id)) names.set(row.user_id, row.display_name);
    }
    return names;
  });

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
  // field, so the row still reads from the Member list when it can. A bare
  // identifier is not a person's name and never reaches the row.
  type ComputerRow = ComputerUsageRow & {
    owner_name?: string | null;
    owner_user_id?: string | null;
  };
  const ownerOf = (row: ComputerRow): string => {
    const named = row.owner_name?.trim();
    if (named) return named;
    const id = row.owner_user_id;
    if (!id) return "—";
    return memberNames().get(id) ?? "—";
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

  // One Member line: the amount is the selected period's Space-provided spend;
  // the month figure, calls, model/compute split, and token counters stay in
  // the row's disclosure. The roster supplies a current Member's name, role,
  // and this month's limit spend; the period summary supplies the period total.
  interface MemberEntry {
    line: UsageLedgerRow;
    periodSpent: number | null;
  }

  const memberEntry = (
    identity: MemberUsageRow,
    spend: MemberUsageRow | undefined,
    rosterRow: MemberUsageRow | undefined,
  ): MemberEntry => {
    const known = spend !== undefined;
    const calls = spend?.calls ?? 0;
    const unpricedCalls = spend?.unpriced_calls ?? 0;
    // A missing period summary (still loading, failed, or for another period)
    // leaves the spend unknown, not zero: the row says so instead of printing
    // a false $0.00.
    const periodSpent = known ? spend.period_spent_micro_usd : null;
    const monthSpent = rosterRow?.month_spent_micro_usd ?? spend?.month_spent_micro_usd ?? 0;
    const facts: UsageBillFact[] = [
      {
        label: t("settings.spaceUsage.members.monthSpend"),
        value:
          props.period === "month"
            ? formatCostCoverage(monthSpent, unpricedCalls, calls)
            : formatMicroUsd(monthSpent),
      },
      { label: t("settings.usage.col.calls"), value: known ? calls.toLocaleString() : "—" },
      {
        label: t("settings.usage.kind.model"),
        value: known
          ? formatCostCoverage(
              (spend.space_cost_micro_usd ?? 0) + (spend.deployment_cost_micro_usd ?? 0),
              unpricedCalls,
              calls,
            )
          : "—",
      },
    ];
    if (hasCompute()) {
      const computeCost = spend?.compute_cost_micro_usd ?? 0;
      const runtime = formatComputeDuration(spend?.compute_seconds ?? 0);
      facts.push({
        label: t("settings.usage.kind.compute"),
        value: known
          ? props.isLocalDeployment
            ? runtime
            : `${formatMicroUsd(computeCost)} · ${runtime}`
          : "—",
      });
    }
    if (known && unpricedCalls > 0) {
      facts.push({
        label: t("settings.usage.detail.unpriced"),
        value: unpricedCalls.toLocaleString(),
      });
    }
    const subParts: string[] = [];
    if (props.account.id === identity.user_id) {
      subParts.push(t("settings.spaceUsage.members.you"));
    }
    if (identity.role !== "member") subParts.push(roleLabel(identity.role));
    // A Local Deployment bills no Model money; when this Member used only
    // Hosted Compute, their row reads the billed runtime instead of $0.00.
    const localRuntimeOnlyMember =
      props.isLocalDeployment === true &&
      calls === 0 &&
      (spend?.space_cost_micro_usd ?? 0) + (spend?.deployment_cost_micro_usd ?? 0) === 0 &&
      (spend?.compute_seconds ?? 0) > 0;
    return {
      periodSpent,
      line: {
        key: `member:${identity.user_id}`,
        name: identity.display_name,
        sub: subParts.length > 0 ? subParts.join(" · ") : undefined,
        amount:
          periodSpent === null
            ? "—"
            : localRuntimeOnlyMember
              ? formatComputeDuration(spend?.compute_seconds ?? 0)
              : formatCostCoverage(periodSpent, unpricedCalls, calls),
        facts,
        usage: spend?.usage,
      },
    };
  };

  // A former Member's name is not needed to explain the bill. One muted total
  // keeps the history exact without printing people who have left.
  const formerEntry = (rows: MemberUsageRow[]): UsageLedgerRow => {
    let cost = 0;
    let calls = 0;
    let seconds = 0;
    let unpricedCalls = 0;
    for (const row of rows) {
      cost += row.period_spent_micro_usd;
      seconds += row.compute_seconds ?? 0;
      calls += row.calls;
      unpricedCalls += row.unpriced_calls;
    }
    return {
      key: "former-members",
      name: t("settings.spaceUsage.members.former"),
      sub: t(
        rows.length === 1
          ? "settings.spaceUsage.members.formerCount.one"
          : "settings.spaceUsage.members.formerCount",
        { count: rows.length },
      ),
      amount:
        props.isLocalDeployment && calls === 0 && cost === 0 && seconds > 0
          ? formatComputeDuration(seconds)
          : formatCostCoverage(cost, unpricedCalls, calls),
      muted: true,
    };
  };

  interface MemberListEntry {
    key: string;
    identity: MemberUsageRow | null;
    roster: MemberUsageRow | undefined;
    spend: MemberUsageRow | undefined;
    line: UsageLedgerRow;
    periodSpent: number | null;
    muted: boolean;
    formerCount?: number;
  }

  const memberEntries = createMemo((): MemberListEntry[] => {
    const answer = summary();
    const rows = answer?.by_member ?? [];
    const named = rows.filter((row) => !formerFlag(row));
    const former = rows.filter((row) => formerFlag(row));
    const entries: MemberListEntry[] = [];
    if (quotaReady()) {
      // A roster that still names someone the ledger already marks as former
      // reads from the ledger: one authoritative answer per person.
      const formerIds = new Set(former.map((row) => row.user_id));
      const roster = (props.quota?.members ?? []).filter((row) => !formerIds.has(row.user_id));
      const byUser = new Map(named.map((row) => [row.user_id, row]));
      const listed = new Set<string>();
      const current: MemberListEntry[] = roster.map((rosterRow) => {
        listed.add(rosterRow.user_id);
        const entry = memberEntry(rosterRow, byUser.get(rosterRow.user_id), rosterRow);
        return {
          key: `member:${rosterRow.user_id}`,
          identity: rosterRow,
          roster: rosterRow,
          spend: byUser.get(rosterRow.user_id),
          line: entry.line,
          periodSpent: entry.periodSpent,
          muted: false,
        };
      });
      current.sort((left, right) => (right.periodSpent ?? -1) - (left.periodSpent ?? -1));
      entries.push(...current);
      // A roster can lag a Member who just joined. Their spend stays named
      // rather than being folded into the former total or hidden.
      const extra: MemberListEntry[] = named
        .filter((row) => !listed.has(row.user_id))
        .map((row) => {
          const entry = memberEntry(row, row, undefined);
          return {
            key: `member:${row.user_id}`,
            identity: row,
            roster: undefined,
            spend: row,
            line: entry.line,
            periodSpent: entry.periodSpent,
            muted: false,
          };
        });
      extra.sort((left, right) => (right.periodSpent ?? -1) - (left.periodSpent ?? -1));
      entries.push(...extra);
    } else {
      // Without a confirmed roster every row stays named, so a failed quota
      // read never hides costs that the period summary can still explain.
      entries.push(
        ...named.map((row) => {
          const entry = memberEntry(row, row, undefined);
          return {
            key: `member:${row.user_id}`,
            identity: row,
            roster: undefined,
            spend: row,
            line: entry.line,
            periodSpent: entry.periodSpent,
            muted: false,
          };
        }),
      );
    }
    if (former.length > 0) {
      entries.push({
        key: "former-members",
        identity: null,
        roster: undefined,
        spend: undefined,
        line: formerEntry(former),
        periodSpent: 0,
        muted: true,
        formerCount: former.length,
      });
    }
    return entries;
  });
  const memberRows = createMemo((): UsageLedgerRow[] => memberEntries().map((entry) => entry.line));

  const modelRows = createMemo((): UsageLedgerRow[] => modelUsageRows(summary()?.by_model ?? []));

  const computerRows = createMemo((): UsageLedgerRow[] =>
    computerUsageRows(summary()?.by_computer ?? [], {
      local: props.isLocalDeployment === true,
      ownerOf,
    }),
  );

  const dimensionValues = (): Dimension[] => {
    const values: Dimension[] = [];
    if (memberRows().length > 0) values.push("member");
    if ((summary()?.by_model.length ?? 0) > 0) values.push("model");
    if (hasCompute() && (summary()?.by_computer?.length ?? 0) > 0) values.push("computer");
    // An empty read still needs one panel to carry its empty state.
    return values.length > 0 ? values : ["member"];
  };

  const activeDimension = (): Dimension => {
    const values = dimensionValues();
    return values.includes(dimension()) ? dimension() : (values[0] ?? "member");
  };

  const activeRows = (): UsageLedgerRow[] => {
    if (activeDimension() === "member") return memberRows();
    if (activeDimension() === "model") return modelRows();
    return computerRows();
  };

  createEffect(
    () => ({ answer: summary(), values: dimensionValues(), selected: dimension() }),
    ({ answer, values, selected }) => {
      // During a period change the answer clears; keeping the reader's
      // dimension until the new list arrives avoids a jump they did not cause.
      if (answer == null) return;
      if (!values.includes(selected)) setDimension(values[0] ?? "member");
    },
  );

  const totalAmount = (): string => {
    const answer = summary();
    if (answer == null) return "";
    return formatCostCoverage(
      answer.total_cost_micro_usd,
      answer.unpriced_calls,
      answer.call_count,
    );
  };

  // A Local Deployment with only Hosted Compute has no Model money to price;
  // its bill reads runtime, never a free $0.00 or an empty source line.
  const localRuntimeOnly = (): boolean => {
    const answer = summary();
    return (
      props.isLocalDeployment === true &&
      hasCompute() &&
      answer != null &&
      answer.call_count === 0 &&
      (answer.by_model?.length ?? 0) === 0 &&
      (answer.compute_seconds ?? 0) > 0
    );
  };
  const runtimeAmount = (): string => {
    const answer = summary();
    return answer ? formatComputeDuration(answer.compute_seconds) : "";
  };
  const billLabel = () =>
    localRuntimeOnly() ? t("settings.usage.kpi.compute") : t("settings.spaceUsage.summary.label");
  const billAmount = () => (localRuntimeOnly() ? runtimeAmount() : totalAmount());
  const billHint = () => (localRuntimeOnly() ? undefined : t("settings.spaceUsage.summary.hint"));
  const billNote = (): string | undefined => {
    const answer = summary();
    if (answer == null || localRuntimeOnly() || answer.unpriced_calls === 0) return undefined;
    return t("settings.spaceUsage.unpricedCalls", { count: answer.unpriced_calls });
  };

  const sourceItems = (): UsageBillSource[] => {
    const answer = summary();
    if (answer == null) return [];
    const items: UsageBillSource[] = [];
    const deployment = scopeCoverage(answer, "deployment");
    if (answer.deployment_cost_micro_usd > 0 || deployment.calls > 0) {
      items.push({
        key: "deployment",
        label: t("settings.usage.source.deploymentModels"),
        amount: scopeCost(answer, "deployment"),
      });
    }
    const space = scopeCoverage(answer, "space");
    if (answer.space_owned_cost_micro_usd > 0 || space.calls > 0) {
      items.push({
        key: "space",
        label: t("settings.usage.source.spaceModels"),
        amount: scopeCost(answer, "space"),
      });
    }
    if (hasCompute() && !props.isLocalDeployment) {
      if ((answer.compute_cost_micro_usd ?? 0) > 0 || (answer.compute_seconds ?? 0) > 0) {
        items.push({
          key: "compute",
          label: t("settings.usage.source.compute"),
          amount: formatMicroUsd(answer.compute_cost_micro_usd ?? 0),
        });
      }
    }
    return items;
  };
  const billSources = (): UsageBillSource[] => {
    if (!localRuntimeOnly()) return sourceItems();
    return [
      {
        key: "compute",
        label: t("settings.usage.source.compute"),
        amount: runtimeAmount(),
      },
    ];
  };

  // Supporting totals stay folded: runs, cache savings, Compute runtime,
  // and the five token counters one action away from the bill.
  const summaryFacts = (): UsageBillFact[] => {
    const answer = summary();
    if (answer == null) return [];
    const facts: UsageBillFact[] = [
      { label: t("settings.usage.col.runs"), value: answer.run_count.toLocaleString() },
    ];
    if (answer.cache_savings_micro_usd > 0) {
      facts.push({
        label: t("settings.usage.kpi.cacheSavings"),
        value: formatMicroUsd(answer.cache_savings_micro_usd),
      });
    }
    if (hasCompute()) {
      facts.push({
        label: t("settings.usage.kpi.compute"),
        value: `${formatComputeDuration(answer.compute_seconds)} · ${sessionsLabel(
          answer.compute_sessions,
        )}`,
      });
    }
    return facts;
  };

  const summaryTokenUsage = (): UsageSummaryResult["usage"] | null => {
    const usage = summary()?.usage;
    return usage && hasUsage(usage) ? usage : null;
  };

  const memberMonthText = (entry: MemberListEntry): string => {
    const periodRow = entry.spend;
    const row = entry.roster ?? entry.identity;
    const monthSpent = row?.month_spent_micro_usd ?? 0;
    return props.period === "month"
      ? formatCostCoverage(monthSpent, periodRow?.unpriced_calls ?? 0, periodRow?.calls ?? 0)
      : formatMicroUsd(monthSpent);
  };

  const empty = (answer: UsageSummaryResult): boolean =>
    answer.call_count === 0 &&
    answer.run_count === 0 &&
    !answer.compute_seconds &&
    !answer.compute_sessions &&
    !answer.total_cost_micro_usd &&
    answer.daily.length === 0 &&
    (answer.by_model?.length ?? 0) === 0 &&
    (answer.by_member?.length ?? 0) === 0 &&
    (answer.by_computer?.length ?? 0) === 0;

  return (
    <Show when={props.shown}>
      <section
        class="settings-section space-usage"
        aria-busy={props.summaryStatus === "loading" ? "true" : undefined}
      >
        <h2 class="settings-section__title">{t("settings.spaceUsage.title")}</h2>
        <Show when={!props.onHead}>
          <UsagePeriodPicker
            period={props.period}
            disabled={props.summaryStatus === "loading"}
            onPeriod={props.onPeriod}
          />
        </Show>
        <p class="panel__note">{t("settings.usage.estimateNote")}</p>

        <Show when={feedback()}>
          <p class="panel__note" role="status">
            {feedback()}
          </p>
        </Show>
        <Show when={writeError()}>
          <Banner tone="error">{writeError()}</Banner>
        </Show>

        <Show when={props.summaryStatus === "error" || props.quotaStatus === "error"}>
          <Banner
            tone="error"
            retryLabel={t("common.retry")}
            retryDisabled={busy()}
            onRetry={() => void props.onRefresh()}
          >
            <Show when={props.summaryStatus === "error"}>
              <span class="space-usage__read-error-line">
                {t("settings.spaceUsage.read.usageError")}
              </span>
            </Show>
            <Show when={props.quotaStatus === "error"}>
              <span class="space-usage__read-error-line">
                {t("settings.spaceUsage.read.quotaError")}
              </span>
            </Show>
          </Banner>
        </Show>

        <Show when={awaitingSummary()}>
          <LoadingState class="rows__empty" label={t("common.loading")} />
        </Show>

        <Show when={summary()}>
          {(answer) => (
            <>
              <Show when={empty(answer())}>
                <EmptyState
                  title={t("settings.spaceUsage.summary.empty")}
                  size="sm"
                  align="start"
                />
              </Show>

              <Show when={!empty(answer())}>
                <UsageBill
                  label={billLabel()}
                  amount={billAmount()}
                  calls={answer().call_count}
                  onLocateUnpriced={
                    answer().by_model.some((row) => row.unpriced_calls > 0)
                      ? () => setDimension("model")
                      : undefined
                  }
                  hint={billHint()}
                  sources={billSources()}
                  note={billNote()}
                  facts={summaryFacts()}
                  usage={summaryTokenUsage()}
                />

                <Show when={activeRows().length > 0}>
                  <div class="space-usage__breakdown">
                    <Show
                      when={dimensionValues().length > 1}
                      fallback={
                        <h3 class="space-usage__breakdown-title">
                          {t(DIMENSION_LABEL[activeDimension()])}
                        </h3>
                      }
                    >
                      <SegmentedControl<Dimension>
                        class="space-usage__breakdown-switch"
                        label={t("settings.usage.detail.dimension")}
                        value={activeDimension()}
                        disabled={props.summaryStatus === "loading"}
                        items={DIMENSION_ORDER.filter((value) =>
                          dimensionValues().includes(value),
                        ).map((value) => ({
                          value,
                          label: t(DIMENSION_LABEL[value]),
                        }))}
                        onChange={(value) => setDimension(value)}
                      />
                    </Show>
                    <Show when={activeDimension() !== "member"}>
                      <UsageLedger
                        rows={activeRows()}
                        label={t(DIMENSION_LABEL[activeDimension()])}
                        modelPrice={props.modelPrice}
                      />
                    </Show>
                  </div>
                </Show>
              </Show>
            </>
          )}
        </Show>

        <Show when={activeDimension() === "member" && (quotaReady() || memberEntries().length > 0)}>
          <div class="space-usage__members">
            <div class="space-usage__block-head">
              <h3 class="space-usage__title">{t("settings.spaceUsage.members.title")}</h3>
              <span class="space-usage__meta">{monthLabel(props.quota?.month_key)}</span>
            </div>
            <Show
              when={memberEntries().length > 0}
              fallback={
                <EmptyState title={t("settings.spaceUsage.members.none")} size="sm" align="start" />
              }
            >
              <ul
                class="space-usage__member-list"
                aria-label={t("settings.spaceUsage.members.title")}
              >
                <For each={memberEntries()}>
                  {(entry) => {
                    let modeInput: HTMLSelectElement | undefined;
                    const roster = () => entry.roster;
                    const editing = () =>
                      roster() !== undefined && editingMember() === roster()?.user_id;
                    const editable = () => {
                      const row = roster();
                      return row !== undefined && canEditMember(row) && quotaReady();
                    };
                    const hasDetail = () =>
                      (entry.line.facts?.length ?? 0) > 0 ||
                      (entry.line.usage !== undefined && hasUsage(entry.line.usage));
                    return (
                      <li
                        class={[
                          "space-usage__member-item",
                          entry.muted ? "space-usage__member-item--muted" : "",
                        ]
                          .filter(Boolean)
                          .join(" ")}
                        data-member={entry.identity?.user_id}
                      >
                        <div class="space-usage__member-row">
                          <div class="space-usage__member-identity">
                            <span class="space-usage__member-name">{entry.line.name}</span>
                            <Show when={entry.line.sub}>
                              {(sub) => <span class="space-usage__member-sub">{sub()}</span>}
                            </Show>
                            <Show
                              when={
                                entry.identity !== null &&
                                summaryMembers().get(entry.identity.user_id) !== undefined &&
                                props.period !== "month"
                              }
                            >
                              <span class="space-usage__member-sub">
                                {t("settings.spaceUsage.members.periodNote", {
                                  period: t(periodLabel(props.period)),
                                  spend: formatCostCoverage(
                                    summaryMembers().get(entry.identity?.user_id ?? "")
                                      ?.period_spent_micro_usd ?? 0,
                                    summaryMembers().get(entry.identity?.user_id ?? "")
                                      ?.unpriced_calls ?? 0,
                                    summaryMembers().get(entry.identity?.user_id ?? "")?.calls ?? 0,
                                  ),
                                })}
                              </span>
                            </Show>
                          </div>
                          <dl class="space-usage__member-figures">
                            <div class="space-usage__figure">
                              <dt>{t("settings.spaceUsage.members.periodSpend")}</dt>
                              <dd class="space-usage__member-amount">{entry.line.amount}</dd>
                            </div>
                            <Show when={entry.identity}>
                              <div class="space-usage__figure">
                                <dt>{t("settings.spaceUsage.members.monthSpend")}</dt>
                                <dd class="space-usage__figure-value">{memberMonthText(entry)}</dd>
                              </div>
                              <div class="space-usage__figure">
                                <dt>
                                  {editing()
                                    ? t("settings.spaceUsage.input.label")
                                    : t("settings.spaceUsage.members.limit")}
                                </dt>
                                <dd class="space-usage__limit-cell">
                                  <Show
                                    when={roster()}
                                    fallback={<span class="space-usage__limit-value">—</span>}
                                  >
                                    {(row) => (
                                      <Show
                                        when={editing()}
                                        fallback={
                                          <>
                                            <span class="space-usage__limit-value">
                                              {row().effective_limit_micro_usd != null
                                                ? formatMicroUsd(
                                                    row().effective_limit_micro_usd ?? 0,
                                                  )
                                                : t("settings.spaceUsage.mode.unlimited")}
                                            </span>
                                            <Show when={row().mode !== "unlimited"}>
                                              <Badge>{t(modeLabel(row().mode))}</Badge>
                                            </Show>
                                          </>
                                        }
                                      >
                                        <span class="space-usage__editor">
                                          <Select
                                            ref={(element) => {
                                              modeInput = element;
                                            }}
                                            size="sm"
                                            name={`member_quota_mode_${row().user_id}`}
                                            ariaLabel={t("settings.spaceUsage.members.limit")}
                                            value={memberMode()}
                                            disabled={
                                              busy() || armedClearMember() === row().user_id
                                            }
                                            onChange={(event) => {
                                              setMemberMode(
                                                event.currentTarget.value as MemberQuotaMode,
                                              );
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
                                          </Select>
                                          <Show when={memberMode() === "custom"}>
                                            <span class="sr-only" id={memberHintId}>
                                              {t("settings.spaceUsage.input.hint")}
                                            </span>
                                            <Input
                                              size="sm"
                                              class="space-usage__input"
                                              name={`member_quota_usd_${row().user_id}`}
                                              ariaLabel={t("settings.spaceUsage.input.label")}
                                              ariaInvalid={Boolean(memberError())}
                                              ariaDescribedBy={memberHintId}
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
                                            {(error) => (
                                              <span class="space-usage__error" role="alert">
                                                {error()}
                                              </span>
                                            )}
                                          </Show>
                                        </span>
                                      </Show>
                                    )}
                                  </Show>
                                </dd>
                              </div>
                            </Show>
                          </dl>
                          <div class="space-usage__member-actions">
                            <Show when={editable() && !editing()}>
                              <IconButton
                                icon="edit"
                                size="sm"
                                disabled={busy()}
                                label={t("settings.spaceUsage.members.editNamed", {
                                  name: entry.line.name,
                                })}
                                onClick={() => {
                                  const row = roster();
                                  if (row) startEditMember(row);
                                }}
                              />
                            </Show>
                            <Show when={editing() && armedClearMember() !== roster()?.user_id}>
                              <Button
                                variant="quiet"
                                size="sm"
                                disabled={busy()}
                                onClick={cancelEditMember}
                              >
                                {t("common.cancel")}
                              </Button>
                              <Button
                                variant="primary"
                                size="sm"
                                disabled={busy()}
                                onClick={() => {
                                  const row = roster();
                                  if (row) void saveMemberLimit(row);
                                }}
                              >
                                {t("common.save")}
                              </Button>
                            </Show>
                            <Show when={editing() && armedClearMember() === roster()?.user_id}>
                              <InlineConfirm
                                armed
                                hiddenTrigger
                                tone="neutral"
                                label={t("settings.spaceUsage.defaultLimit.clear")}
                                confirmLabel={t("settings.spaceUsage.clearConfirm")}
                                hint={t("settings.spaceUsage.member.clearHint", {
                                  name: entry.line.name,
                                })}
                                disabled={busy()}
                                onArm={() => setArmedClearMember(roster()?.user_id ?? null)}
                                onCancel={() => setArmedClearMember(null)}
                                fallback={() => modeInput}
                                onConfirm={() => {
                                  const row = roster();
                                  return row
                                    ? writeMemberLimit(row.user_id, memberMode(), null)
                                    : Promise.resolve();
                                }}
                              />
                            </Show>
                          </div>
                        </div>
                        <Show when={hasDetail()}>
                          <Disclosure
                            class="space-usage__member-details"
                            title={t("settings.usage.row.showDetails")}
                          >
                            <Show when={(entry.line.facts?.length ?? 0) > 0}>
                              <dl class="space-usage__member-facts">
                                <For each={entry.line.facts}>
                                  {(fact) => (
                                    <div class="space-usage__member-fact">
                                      <dt>{fact.label}</dt>
                                      <dd>{fact.value}</dd>
                                    </div>
                                  )}
                                </For>
                              </dl>
                            </Show>
                            <Show
                              when={
                                entry.line.usage && hasUsage(entry.line.usage)
                                  ? entry.line.usage
                                  : null
                              }
                            >
                              {(usage) => <UsageCounts usage={usage()} />}
                            </Show>
                          </Disclosure>
                        </Show>
                      </li>
                    );
                  }}
                </For>
              </ul>
            </Show>
          </div>
        </Show>

        {/* The credit balance and the unpriced-Model warning belong to the
            quota read, not to the period's usage summary: they stay visible
            when the period read is still loading or failed. */}
        <Show when={unpriced().length > 0}>
          <Banner
            tone="warning"
            class="space-usage__warning"
            action={
              <Button variant="quiet" size="sm" onClick={() => props.onOpenModels()}>
                {t("settings.spaceUsage.openModels")}
              </Button>
            }
          >
            {t("settings.spaceUsage.unpricedWarning", {
              count: String(unpriced().length),
            })}
          </Banner>
        </Show>

        <Show when={credit()}>
          {(balance) => {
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
                <Meter
                  class="space-usage__meter"
                  label={t("settings.spaceUsage.credit.title")}
                  value={balance().spent_micro_usd}
                  max={balance().granted_micro_usd}
                  zeroMax="full"
                  tone={
                    balance().exhausted ? "danger" : balance().low_credit ? "warning" : "accent"
                  }
                  valueText={t("settings.spaceUsage.credit.detail", {
                    spent: formatMicroUsd(balance().spent_micro_usd),
                    granted: formatMicroUsd(balance().granted_micro_usd),
                  })}
                />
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
                <Show
                  when={
                    (balance().exhausted || balance().low_credit) && balance().billing_support_url
                  }
                >
                  <CreditSupportLink
                    href={balance().billing_support_url ?? null}
                    label={t(
                      balance().suspended || balance().global_paused
                        ? "credit.contactOperator"
                        : "credit.requestMore",
                    )}
                  />
                </Show>
              </div>
            );
          }}
        </Show>

        <Show
          when={quotaReady()}
          fallback={
            <Show when={props.quotaStatus === "loading" || props.quotaStatus === "idle"}>
              <LoadingState class="rows__empty" label={t("common.loading")} />
            </Show>
          }
        >
          <div class="space-usage__block">
            <div class="space-usage__block-head">
              <h3 class="space-usage__title">{t("settings.spaceUsage.defaultLimit.title")}</h3>
              <Show when={isOwner() && !editingDefault()}>
                <IconButton
                  icon="edit"
                  size="sm"
                  label={t("settings.models.edit")}
                  disabled={busy()}
                  onClick={startEditDefault}
                />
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
                  <label class="space-usage__field" for="default-quota-usd">
                    <span class="space-usage__field-label">
                      {t("settings.spaceUsage.input.label")}
                    </span>
                    <Input
                      id="default-quota-usd"
                      class="space-usage__input"
                      inputmode="decimal"
                      name="default_quota_usd"
                      ariaLabel={t("settings.spaceUsage.input.label")}
                      ariaInvalid={Boolean(defaultError())}
                      ariaDescribedBy={defaultHintId}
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
                    <Button variant="quiet" disabled={busy()} onClick={cancelEditDefault}>
                      {t("common.cancel")}
                    </Button>
                    <Button
                      variant="primary"
                      type="submit"
                      disabled={busy() || armedClearDefault()}
                    >
                      {t("settings.spaceUsage.defaultLimit.save")}
                    </Button>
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
        </Show>
      </section>
    </Show>
  );
}
