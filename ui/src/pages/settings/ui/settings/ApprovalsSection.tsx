import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type {
  Account,
  ApprovalMode,
  Bot,
  Computer,
  EffectiveReviewModel,
  LocalExecutionPolicy,
  Model,
  Provider,
  ReviewModelSource,
  Rule,
  User,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { computerDisplayName } from "@/shared/lib/computerIdentity";
import { isComputerTool } from "@/shared/lib/computerTool";
import { modelUsable } from "@/shared/lib/modelPresentation";
import { toolDisplayName } from "@/shared/lib/toolNames";
import Banner from "@/shared/ui/Banner";
import DetailRow from "@/shared/ui/DetailRow";
import { Select } from "@/shared/ui/Field";
import Icon, { type IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import Radio from "@/shared/ui/Radio";
import type { SettingsReadStatus } from "../../model/store";
import "./SettingsGroup.css";
import "./ApprovalsSection.css";

const APPROVAL_CHOICES: Record<
  ApprovalMode,
  {
    label: MessageKey;
    /** One line that answers "what happens now" for this mode. */
    summary: MessageKey;
    hint: MessageKey;
    icon: IconName;
  }
> = {
  standard: {
    label: "settings.approvals.standard",
    summary: "settings.approvals.standard.summary",
    hint: "settings.approvals.standard.hint",
    icon: "shield",
  },
  never_ask: {
    label: "settings.approvals.neverAsk",
    summary: "settings.approvals.neverAsk.summary",
    hint: "settings.approvals.neverAsk.hint",
    icon: "pause",
  },
  auto: {
    label: "settings.approvals.auto",
    summary: "settings.approvals.auto.summary",
    hint: "settings.approvals.auto.hint",
    icon: "eye",
  },
};
const APPROVAL_ORDER: ApprovalMode[] = ["standard", "never_ask", "auto"];

const SOURCE_LABEL: Record<ReviewModelSource, MessageKey> = {
  space: "settings.approvals.source.space",
  config: "settings.approvals.source.config",
  default: "settings.approvals.source.default",
  personal: "settings.approvals.source.personal",
};

// A Local Computer's execution policy, in the order a reader decides: run,
// confirm once, confirm every time. The options are the ones the Personal
// Computers detail uses, so both controls speak the same words.
const POLICY_ORDER: LocalExecutionPolicy[] = ["allow", "ask_first", "ask_every"];
const POLICY_LABEL: Record<LocalExecutionPolicy, MessageKey> = {
  allow: "settings.computers.policy.allow",
  ask_first: "settings.computers.policy.askFirst",
  ask_every: "settings.computers.policy.askEvery",
};
const POLICY_HINT: Record<LocalExecutionPolicy, MessageKey> = {
  allow: "settings.computers.policy.allow.hint",
  ask_first: "settings.computers.policy.askFirst.hint",
  ask_every: "settings.computers.policy.askEvery.hint",
};

type RuleCategory = "computer" | "mcp" | "skill";
const RULE_CATEGORIES: RuleCategory[] = ["computer", "mcp", "skill"];
const RULE_CATEGORY_LABEL: Record<RuleCategory, MessageKey> = {
  computer: "settings.approvals.rules.group.computer",
  mcp: "settings.approvals.rules.group.mcp",
  skill: "settings.approvals.rules.group.skill",
};

function modelName(model: Model): string {
  return model.display_name ?? model.name;
}

export default function ApprovalsSection(props: {
  shown: boolean;
  account: Account;
  busy: boolean;
  approvalMode: ApprovalMode;
  autoReviewAvailable: boolean | null;
  reviewModelConfigured: string | null;
  reviewModelEffective: EffectiveReviewModel | null;
  models: Model[];
  providers: Provider[];
  computers: Computer[];
  bots: Bot[];
  users: User[];
  rules: Rule[];
  rulesStatus: SettingsReadStatus;
  onApprovalMode: (mode: ApprovalMode) => Promise<boolean>;
  onReviewModel: (model: string | null) => Promise<boolean>;
  onSetExecutionPolicy: (computer: Computer, policy: LocalExecutionPolicy) => Promise<boolean>;
  onRefreshRules: () => Promise<void>;
  onRemoveRule: (rule: string) => Promise<boolean>;
}) {
  const [approvalError, setApprovalError] = createSignal<MessageKey | null>(null);
  const [modelError, setModelError] = createSignal<MessageKey | null>(null);
  const [modelSaving, setModelSaving] = createSignal(false);
  const [policyDraft, setPolicyDraft] = createSignal<{
    computer: string;
    policy: LocalExecutionPolicy;
  } | null>(null);
  const [policyError, setPolicyError] = createSignal<MessageKey | null>(null);
  const [removingRule, setRemovingRule] = createSignal<string | null>(null);
  const [ruleError, setRuleError] = createSignal<MessageKey | null>(null);
  const [armedRule, setArmedRule] = createSignal<string | null>(null);

  let approvalGroup: HTMLDivElement | undefined;

  // Auto review has no usable review model right now; the option says what
  // runs instead, before the User can choose it.
  const autoUnavailable = () =>
    props.approvalMode === "auto" && props.autoReviewAvailable === false;
  const hintOf = (mode: ApprovalMode) =>
    mode === "auto" && props.autoReviewAvailable === false
      ? t("settings.approvals.unavailable")
      : t(APPROVAL_CHOICES[mode].hint);

  async function chooseApprovalMode(mode: ApprovalMode) {
    setApprovalError(null);
    let saved = false;
    try {
      saved = await props.onApprovalMode(mode);
    } catch {
      saved = false;
    }
    setApprovalError(saved ? null : "settings.approvals.error");
    if (!saved && approvalGroup) {
      // The browser already moved the native radio. Put the group back on the
      // mode the server confirmed, so a refused write cannot look applied.
      for (const input of approvalGroup.querySelectorAll<HTMLInputElement>(
        'input[name="approval_mode"]',
      )) {
        input.checked = input.value === props.approvalMode;
      }
    }
  }

  // The Space or Deployment Models an Admin may pick for Auto review: never a
  // Personal Model, and only one whose Provider and Model are unpaused and
  // whose Model can call tools.
  const usableModels = createMemo(() =>
    props.models
      .filter((model) => {
        const provider = props.providers.find((known) => known.id === model.provider);
        const scope = model.scope ?? provider?.scope ?? "space";
        if (scope === "personal" || provider?.scope === "personal") return false;
        return model.tools && modelUsable(model, props.providers);
      })
      .sort((left, right) => modelName(left).localeCompare(modelName(right))),
  );

  // A recorded choice whose Model no longer resolves stays visible, so the
  // Admin can see what the Space still holds and clear it.
  const orphanModel = () => {
    const configured = props.reviewModelConfigured;
    if (configured === null) return null;
    return usableModels().some((model) => model.id === configured) ? null : configured;
  };

  const sourceLabel = (source: ReviewModelSource): string => {
    const label = SOURCE_LABEL[source];
    return label ? t(label) : source;
  };
  // The picker labels a Model by its display name; the effective Model carries
  // the provider's raw name, so resolve the id against the list the picker
  // uses and fall back to the server's name only when the Model is unknown.
  const effectiveName = () => {
    const current = props.reviewModelEffective;
    if (!current) return null;
    const known = props.models.find((model) => model.id === current.id);
    return known ? modelName(known) : current.name;
  };
  const effectiveLine = () => {
    const current = props.reviewModelEffective;
    if (!current) {
      // An older Space that knows a config reviewer reports availability (or
      // nothing) without the effective fields; only a confirmed absence is
      // "no usable review model".
      return t(
        props.autoReviewAvailable === false
          ? "settings.approvals.model.none"
          : "settings.approvals.model.unreported",
      );
    }
    return t("settings.approvals.model.effective", {
      name: effectiveName() ?? current.name,
      source: sourceLabel(current.source),
    });
  };
  // A configured Model still counts as effective when its Provider key or
  // runtime is absent; the availability note belongs beside that line, not
  // into a "no review model configured" banner.
  const effectiveUnavailable = () =>
    props.reviewModelEffective !== null && props.autoReviewAvailable === false;

  createEffect(
    () => props.shown,
    (shown) => {
      if (!shown) {
        setApprovalError(null);
        setModelError(null);
        setPolicyDraft(null);
        setPolicyError(null);
        setRemovingRule(null);
        setRuleError(null);
        setArmedRule(null);
      }
    },
  );

  // A Member cannot choose the Model, so the read-only line names the recorded
  // choice when it differs from the Model that really reviews: the configured
  // Model is then unusable, and the fallback must not look like the choice.
  const configuredDiffers = () =>
    props.reviewModelConfigured !== null &&
    props.reviewModelConfigured !== props.reviewModelEffective?.id;

  async function chooseReviewModel(select: HTMLSelectElement) {
    if (props.busy || modelSaving()) return;
    const previous = props.reviewModelConfigured ?? "";
    const next = select.value === "" ? null : select.value;
    if ((props.reviewModelConfigured ?? null) === next) return;
    setModelError(null);
    setModelSaving(true);
    let saved = false;
    try {
      saved = await props.onReviewModel(next);
    } catch {
      saved = false;
    } finally {
      setModelSaving(false);
    }
    if (!saved) {
      setModelError("settings.approvals.model.error");
      select.value = previous;
    }
  }

  const localComputers = createMemo(() =>
    props.computers.filter(
      (computer) => computer.owner === props.account.id && computer.kind === "local",
    ),
  );

  function executionPolicyOf(computer: Computer): LocalExecutionPolicy {
    const draft = policyDraft();
    if (draft !== null && draft.computer === computer.id) return draft.policy;
    return computer.execution_policy ?? "ask_first";
  }

  async function chooseExecutionPolicy(computer: Computer, policy: LocalExecutionPolicy) {
    if (props.busy || policyDraft() !== null || executionPolicyOf(computer) === policy) return;
    setPolicyError(null);
    setPolicyDraft({ computer: computer.id, policy });
    let saved = false;
    try {
      saved = await props.onSetExecutionPolicy(computer, policy);
    } catch {
      saved = false;
    }
    // The refreshed record is the confirmed value; dropping the draft lets
    // the next read speak for itself. A refused write keeps the old value.
    setPolicyDraft(null);
    if (!saved) setPolicyError("settings.approvals.computers.error");
  }

  const botOf = (rule: Rule) => props.bots.find((bot) => bot.id === rule.bot) ?? null;

  const serverNameOf = (rule: Rule) => rule.server_name ?? rule.server ?? "";
  const skillNameOf = (rule: Rule) => rule.skill_name ?? rule.skill ?? "";

  const userNameOf = (id: string) => props.users.find((user) => user.id === id)?.display_name ?? id;

  function categoryOf(rule: Rule): RuleCategory {
    if (rule.server) return "mcp";
    if (rule.skill || rule.tool === "run_skill_script") return "skill";
    return "computer";
  }

  // One group per Bot that has rules, in the order the roster lists them; a
  // Bot that left the roster still keeps its group under its identifier.
  const botGroups = createMemo(() => {
    const byBot = new Map<string, Rule[]>();
    for (const rule of props.rules) {
      const known = byBot.get(rule.bot);
      if (known) known.push(rule);
      else byBot.set(rule.bot, [rule]);
    }
    const order: string[] = [];
    for (const bot of props.bots) {
      if (byBot.has(bot.id) && !order.includes(bot.id)) order.push(bot.id);
    }
    for (const id of [...byBot.keys()].sort()) {
      if (!order.includes(id)) order.push(id);
    }
    return order.map((bot) => ({
      bot,
      name: props.bots.find((known) => known.id === bot)?.name ?? bot,
      sections: RULE_CATEGORIES.map((category) => ({
        category,
        title: RULE_CATEGORY_LABEL[category],
        rules: (byBot.get(bot) ?? []).filter((rule) => categoryOf(rule) === category),
      })).filter((section) => section.rules.length > 0),
    }));
  });

  // What one rule covers, in the record's words. A skill or server rule names
  // its skill or server so two rules for the same tool stay apart.
  function scopeText(rule: Rule): string {
    const parts: string[] = [];
    if (rule.skill) parts.push(t("bot.rules.scope.skill", { skill: skillNameOf(rule) }));
    if (rule.script) parts.push(t("bot.rules.scope.script", { script: rule.script }));
    if (rule.server) {
      parts.push(
        t("bot.rules.scope.server", {
          server: serverNameOf(rule),
          tool: toolDisplayName(rule.tool, true),
        }),
      );
    }
    if (rule.command_prefix) {
      parts.push(t("approval.scope.shell", { prefix: rule.command_prefix }));
    }
    if (rule.path_prefix) parts.push(t("approval.scope.files", { path: rule.path_prefix }));
    return parts.length === 0
      ? t("bot.rules.scope.all", { tool: toolDisplayName(rule.tool, rule.server != null) })
      : parts.join(" · ");
  }

  // The Computer a rule covers, when its tool runs on one. A legacy rule with
  // no Computer field covers its Bot's Home; a Computer the list no longer
  // holds keeps its identifier rather than disappearing from the row.
  function computerLabel(rule: Rule): string | null {
    if (!isComputerTool(rule.tool, rule.server)) return null;
    const home = botOf(rule)?.computer ?? null;
    const covered = rule.computer ?? rule.app_computer ?? home;
    if (covered === null || covered === undefined) return null;
    const known = props.computers.find((computer) => computer.id === covered);
    const name = known ? computerDisplayName(known, props.computers) : covered;
    return covered === home ? t("botGrants.rules.home", { computer: name }) : name;
  }

  function removeLabel(rule: Rule): string {
    if (rule.skill) {
      return rule.script === undefined || rule.script === null
        ? t("bot.rules.remove", { tool: skillNameOf(rule) })
        : t("bot.rules.remove.skill", { skill: skillNameOf(rule), script: rule.script });
    }
    if (rule.server) {
      return t("bot.rules.remove.server", {
        server: serverNameOf(rule),
        tool: toolDisplayName(rule.tool, true),
      });
    }
    if (rule.command_prefix || rule.path_prefix) {
      return t("bot.rules.remove", { tool: scopeText(rule) });
    }
    return t("bot.rules.remove", { tool: toolDisplayName(rule.tool) });
  }

  async function remove(rule: Rule) {
    if (props.busy || removingRule() !== null) return;
    setRuleError(null);
    setRemovingRule(rule.rule);
    let removed = false;
    try {
      removed = await props.onRemoveRule(rule.rule);
    } catch {
      removed = false;
    } finally {
      setRemovingRule(null);
    }
    if (removed) setArmedRule(null);
    else setRuleError("settings.approvals.rules.removeError");
  }

  function ruleRow(rule: Rule) {
    const pending = () => removingRule() === rule.rule;
    const computer = () => computerLabel(rule);
    let removeButton: HTMLButtonElement | undefined;
    return (
      <div class="row" aria-busy={pending() ? "true" : undefined}>
        <span class={`chip chip--${rule.effect}`}>{t(`bot.rules.effect.${rule.effect}`)}</span>
        <span class="row__text">
          <span class={rule.server ? "row__name mono" : "row__name"}>
            {toolDisplayName(rule.tool, rule.server != null)}
          </span>
          <span class="row__meta">{scopeText(rule)}</span>
          <Show when={computer()}>
            {(covered) => (
              <span class="row__meta">
                {t("botGrants.rules.computer")}: {covered()}
              </span>
            )}
          </Show>
          <Show when={rule.user !== props.account.id}>
            <span class="row__meta">
              {t("settings.approvals.rules.author", { name: userNameOf(rule.user) })}
            </span>
          </Show>
          <Show when={pending()}>
            <span class="row__meta">{t("settings.approvals.rules.removing")}</span>
          </Show>
        </span>
        <Show when={armedRule() !== rule.rule}>
          <IconButton
            ref={(element) => {
              removeButton = element;
            }}
            icon="x"
            label={removeLabel(rule)}
            class="row__remove"
            disabled={props.busy || pending()}
            onClick={() => setArmedRule(rule.rule)}
          />
        </Show>
        <InlineConfirm
          armed={armedRule() === rule.rule}
          hiddenTrigger
          label={removeLabel(rule)}
          confirmLabel={t("settings.approvals.rules.remove")}
          hint={t("settings.approvals.rules.removeHint")}
          disabled={props.busy || pending()}
          working={pending()}
          fallback={() => removeButton}
          onArm={() => setArmedRule(rule.rule)}
          onCancel={() => setArmedRule(null)}
          onConfirm={() => remove(rule)}
        />
      </div>
    );
  }

  return (
    <Show when={props.shown}>
      <section class="settings-section">
        <h2 class="settings-section__title">{t("settings.section.approvals")}</h2>

        <div class="settings-group">
          <h3 class="settings-group__title">{t("settings.approvals.mode.title")}</h3>
          <div
            ref={approvalGroup}
            class="rows"
            role="radiogroup"
            aria-label={t("settings.approvals.mode.title")}
          >
            <For each={APPROVAL_ORDER}>
              {(mode) => (
                <Radio
                  class="row settings-choice"
                  name="approval_mode"
                  value={mode}
                  checked={props.approvalMode === mode}
                  disabled={props.busy}
                  onChange={() => void chooseApprovalMode(mode)}
                >
                  <span class="settings-choice__icon">
                    <Icon name={APPROVAL_CHOICES[mode].icon} size="sm" />
                  </span>
                  <span class="row__text">
                    <span class="row__name">{t(APPROVAL_CHOICES[mode].label)}</span>
                    <span class="row__meta">{t(APPROVAL_CHOICES[mode].summary)}</span>
                    <span class="row__meta">{hintOf(mode)}</span>
                  </span>
                </Radio>
              )}
            </For>
          </div>
          <Show when={autoUnavailable()}>
            <Banner tone="warning">{t("settings.approvals.unavailable")}</Banner>
          </Show>
          <Show when={approvalError()}>{(key) => <Banner tone="error">{t(key())}</Banner>}</Show>
        </div>

        <div class="settings-group">
          <h3 class="settings-group__title">{t("settings.approvals.model.title")}</h3>
          <p class="settings-group__note">{t("settings.approvals.model.note")}</p>
          <Show
            when={props.account.is_admin}
            fallback={<p class="settings-group__note">{t("settings.approvals.model.member")}</p>}
          >
            <DetailRow label={t("settings.approvals.model.select")} class="detail-row--inline">
              <Select
                class="select--inline"
                size="sm"
                name="space_review_model"
                ariaLabel={t("settings.approvals.model.select")}
                value={props.reviewModelConfigured ?? ""}
                disabled={props.busy || modelSaving()}
                onChange={(event) => void chooseReviewModel(event.currentTarget)}
              >
                <option value="">{t("settings.approvals.model.follow")}</option>
                <For each={usableModels()}>
                  {(model) => <option value={model.id}>{modelName(model)}</option>}
                </For>
                <Show when={orphanModel()}>
                  {(model) => (
                    <option value={model()}>
                      {t("settings.approvals.model.configured", { model: model() })}
                    </option>
                  )}
                </Show>
              </Select>
            </DetailRow>
          </Show>
          <div class="rows">
            <div class="row">
              <span class="row__text">
                <span class="row__name">{effectiveLine()}</span>
                <Show when={!props.account.is_admin && configuredDiffers()}>
                  <span class="row__meta">
                    {t("settings.approvals.model.configured", {
                      model: props.reviewModelConfigured ?? "",
                    })}
                  </span>
                </Show>
              </span>
            </div>
          </div>
          <Show when={effectiveUnavailable()}>
            <Banner tone="warning">{t("settings.approvals.model.unavailable")}</Banner>
          </Show>
          <Show when={modelError()}>{(key) => <Banner tone="error">{t(key())}</Banner>}</Show>
        </div>

        <div class="settings-group">
          <h3 class="settings-group__title">{t("settings.approvals.computers.title")}</h3>
          <p class="settings-group__note">{t("settings.computers.policy.hint")}</p>
          <Show
            when={localComputers().length > 0}
            fallback={<p class="rows__empty">{t("settings.approvals.computers.empty")}</p>}
          >
            <div class="rows">
              <For each={localComputers()}>
                {(computer) => {
                  const name = () => computerDisplayName(computer, props.computers);
                  return (
                    <div class="row approvals-computer">
                      <span class="row__text">
                        <span class="row__name">{name()}</span>
                        <span class="row__meta">
                          {t(computer.online ? "chat.online" : "chat.offline")}
                        </span>
                        <span class="row__meta approvals-computer__hint">
                          {t(POLICY_HINT[executionPolicyOf(computer)])}
                        </span>
                      </span>
                      <Select
                        class="select--inline"
                        size="sm"
                        name={`approval_execution_policy_${computer.id}`}
                        ariaLabel={`${t("settings.computers.policy.title")} · ${name()}`}
                        value={executionPolicyOf(computer)}
                        disabled={props.busy || policyDraft() !== null}
                        onChange={(event) =>
                          void chooseExecutionPolicy(
                            computer,
                            event.currentTarget.value as LocalExecutionPolicy,
                          )
                        }
                      >
                        <For each={POLICY_ORDER}>
                          {(policy) => <option value={policy}>{t(POLICY_LABEL[policy])}</option>}
                        </For>
                      </Select>
                    </div>
                  );
                }}
              </For>
            </div>
          </Show>
          <Show when={policyError()}>{(key) => <Banner tone="error">{t(key())}</Banner>}</Show>
        </div>

        <div class="settings-group">
          <h3 class="settings-group__title">{t("settings.approvals.rules.title")}</h3>
          <Show when={props.rulesStatus === "error"}>
            <Banner
              tone="error"
              retryLabel={t("common.retry")}
              onRetry={() => void props.onRefreshRules()}
            >
              {t("settings.read.error")}
            </Banner>
          </Show>
          <Show
            when={props.rules.length > 0}
            fallback={
              <Show
                when={props.rulesStatus === "ready"}
                fallback={
                  <Show when={props.rulesStatus !== "error"}>
                    <p class="rows__empty">{t("common.loading")}</p>
                  </Show>
                }
              >
                <p class="rows__empty">{t("settings.approvals.rules.empty")}</p>
              </Show>
            }
          >
            <div class="approvals-rules">
              <For each={botGroups()}>
                {(group) => (
                  <div class="approvals-rules__bot">
                    <h4 class="approvals-rules__bot-name">{group.name}</h4>
                    <For each={group.sections}>
                      {(section) => (
                        <div class="approvals-rules__section">
                          <h5 class="approvals-rules__group-title">{t(section.title)}</h5>
                          <div class="rows">
                            <For each={section.rules}>{(rule) => ruleRow(rule)}</For>
                          </div>
                        </div>
                      )}
                    </For>
                  </div>
                )}
              </For>
            </div>
          </Show>
          <Show when={ruleError()}>{(key) => <Banner tone="error">{t(key())}</Banner>}</Show>
        </div>
      </section>
    </Show>
  );
}
