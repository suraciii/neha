import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type {
  Account,
  ApprovalExceptionView,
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
import { computerDisplayName } from "@/shared/lib/computers";
import { modelUsable } from "@/shared/lib/models";
import {
  type DisplayedRuleItem,
  groupRulesForDisplay,
  presentRuleItem,
  type RuleTargetIssue,
  ruleIssueOf,
  ruleTargets,
  toolDisplayName,
} from "@/shared/lib/tools";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import DetailRow from "@/shared/ui/DetailRow";
import Disclosure from "@/shared/ui/Disclosure";
import { Field, Input, Select } from "@/shared/ui/Field";
import Icon, { type IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import Radio from "@/shared/ui/Radio";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import Switch from "@/shared/ui/Switch";
import type { SettingsReadStatus } from "../../model/store";
import { recordedExecutionPolicy } from "./computers/presentation";
import "./SettingsGroup.css";
import "./ApprovalsSection.css";

const APPROVAL_CHOICES: Record<
  ApprovalMode,
  {
    label: MessageKey;
    hint: MessageKey;
    icon: IconName;
  }
> = {
  standard: {
    label: "settings.approvals.standard",
    hint: "settings.approvals.standard.hint",
    icon: "shield",
  },
  auto: {
    label: "settings.approvals.auto",
    hint: "settings.approvals.auto.hint",
    icon: "sparkles",
  },
  never_ask: {
    label: "settings.approvals.neverAsk",
    hint: "settings.approvals.neverAsk.hint",
    icon: "check",
  },
};
// Monotonic progression: cautious -> AI -> hands-off.
const APPROVAL_ORDER: ApprovalMode[] = ["standard", "auto", "never_ask"];

const SOURCE_LABEL: Record<ReviewModelSource, MessageKey> = {
  space: "settings.approvals.source.space",
  config: "settings.approvals.source.config",
  default: "settings.approvals.source.default",
  personal: "settings.approvals.source.personal",
};

// The built-in payment confirmation is always present on the effective list;
// the UI still renders its row when an older Space omits the field.
const BUILTIN_PAYMENTS = "builtin:payments";

// The deterministic tools the Advanced form builds rules for, matching the
// Bot panel's own rule form.
const RULE_TOOLS = ["shell", "read_file", "write_file", "list_files"];

export default function ApprovalsSection(props: {
  shown: boolean;
  account: Account;
  busy: boolean;
  approvalMode: ApprovalMode;
  autoReviewAvailable: boolean | null;
  reviewModelConfigured: string | null;
  reviewModelEffective: EffectiveReviewModel | null;
  approvalExceptions: ApprovalExceptionView[];
  models: Model[];
  providers: Provider[];
  computers: Computer[];
  bots: Bot[];
  users: User[];
  rules: Rule[];
  rulesStatus: SettingsReadStatus;
  soloLocal: boolean;
  onApprovalMode: (mode: ApprovalMode) => Promise<boolean>;
  onReviewModel: (model: string | null) => Promise<boolean>;
  onAddException: (effect: "ask" | "allow", text: string) => Promise<boolean>;
  onRemoveException: (id: string) => Promise<boolean>;
  onToggleException: (id: string, enabled: boolean) => Promise<boolean>;
  /** Opens the owning Computer's detail page. */
  onOpenComputer: (computer: string) => void;
  onSetExecutionPolicy: (computer: Computer, policy: LocalExecutionPolicy) => Promise<boolean>;
  onRefreshRules: () => Promise<void>;
  onRemoveRules: (rules: string[]) => Promise<boolean>;
  onAddRule: (rule: {
    bot: string;
    effect: Rule["effect"];
    tool: string;
    command_prefix: string | null;
    path_prefix: string | null;
    computer?: string | null;
  }) => Promise<boolean>;
}) {
  const [approvalError, setApprovalError] = createSignal<MessageKey | null>(null);
  const [modeDraft, setModeDraft] = createSignal<ApprovalMode | null>(null);
  const [removingRule, setRemovingRule] = createSignal<string | null>(null);
  const [ruleError, setRuleError] = createSignal<MessageKey | null>(null);
  const [armedRule, setArmedRule] = createSignal<string | null>(null);
  const [modelSaving, setModelSaving] = createSignal(false);
  const [modelError, setModelError] = createSignal<MessageKey | null>(null);
  const [policyDraft, setPolicyDraft] = createSignal<{
    computer: string;
    policy: LocalExecutionPolicy;
  } | null>(null);
  const [policyError, setPolicyError] = createSignal<MessageKey | null>(null);
  const [adding, setAdding] = createSignal<"ask" | "allow" | null>(null);
  const [draftText, setDraftText] = createSignal("");
  const [exceptionError, setExceptionError] = createSignal<{
    effect: "ask" | "allow";
    key: MessageKey;
  } | null>(null);
  const [exceptionSaving, setExceptionSaving] = createSignal(false);
  const [togglingException, setTogglingException] = createSignal<string | null>(null);
  const [removingException, setRemovingException] = createSignal<string | null>(null);
  const [advancedOpen, setAdvancedOpen] = createSignal(false);
  const [ruleBot, setRuleBot] = createSignal("");
  const [ruleComputer, setRuleComputer] = createSignal("");
  const [ruleEffect, setRuleEffect] = createSignal<Rule["effect"]>("ask");
  const [ruleTool, setRuleTool] = createSignal("");
  const [ruleCommand, setRuleCommand] = createSignal("");
  const [rulePath, setRulePath] = createSignal("");
  const [ruleFormError, setRuleFormError] = createSignal<MessageKey | null>(null);
  const [ruleSaving, setRuleSaving] = createSignal(false);

  let approvalGroup: HTMLFieldSetElement | undefined;
  let reviewSelect: HTMLSelectElement | undefined;

  const hintOf = (mode: ApprovalMode) =>
    mode === "auto" && props.autoReviewAvailable === false
      ? t("settings.approvals.unavailable")
      : t(APPROVAL_CHOICES[mode].hint);

  const activeMode = () => modeDraft() ?? props.approvalMode;

  async function chooseApprovalMode(mode: ApprovalMode) {
    setApprovalError(null);
    setModeDraft(mode);
    let saved = false;
    try {
      saved = await props.onApprovalMode(mode);
    } catch {
      saved = false;
    } finally {
      setModeDraft(null);
    }
    setApprovalError(saved ? null : "settings.approvals.error");
    if (!saved && approvalGroup) {
      // Put the native radio group back on the mode the server confirmed so a
      // refused write cannot look applied.
      for (const input of approvalGroup.querySelectorAll<HTMLInputElement>(
        'input[name="approval_mode"]',
      )) {
        input.checked = input.value === props.approvalMode;
      }
    }
  }

  const sourceLabel = (source: ReviewModelSource): string => {
    const label = SOURCE_LABEL[source];
    return label ? t(label) : source;
  };
  const effectiveName = () => {
    const current = props.reviewModelEffective;
    if (!current) return null;
    const known = props.models.find((model) => model.id === current.id);
    return known ? (known.display_name ?? known.name) : current.name;
  };
  const effectiveUnavailable = () =>
    props.reviewModelEffective !== null && props.autoReviewAvailable === false;
  const configuredDiffers = () =>
    props.reviewModelConfigured !== null &&
    props.reviewModelConfigured !== props.reviewModelEffective?.id;

  const currentLine = (): string | null => {
    const current = props.reviewModelEffective;
    if (!current) {
      return props.autoReviewAvailable === false ? null : t("settings.approvals.model.unreported");
    }
    return t("settings.approvals.model.effective", {
      name: effectiveName() ?? current.name,
      source: sourceLabel(current.source),
    });
  };
  const modelWarning = (): string | null => {
    if (effectiveUnavailable()) return t("settings.approvals.model.unavailable");
    if (configuredDiffers()) {
      return t("settings.approvals.model.configured", {
        model: props.reviewModelConfigured ?? "",
      });
    }
    if (props.reviewModelEffective === null && props.autoReviewAvailable === false) {
      return t("settings.approvals.model.none");
    }
    return null;
  };
  const usableReviewModels = createMemo(() =>
    props.models
      .filter((model) => {
        const provider = props.providers.find((known) => known.id === model.provider);
        const scope = model.scope ?? provider?.scope ?? "space";
        if (scope === "personal" || provider?.scope === "personal") return false;
        return model.tools && modelUsable(model, props.providers);
      })
      .sort((left, right) =>
        (left.display_name ?? left.name).localeCompare(right.display_name ?? right.name),
      ),
  );
  const orphanReviewModel = () =>
    props.reviewModelConfigured !== null &&
    !usableReviewModels().some((model) => model.id === props.reviewModelConfigured)
      ? props.reviewModelConfigured
      : null;

  async function chooseReviewModel(value: string) {
    if (props.busy || modelSaving()) return;
    setModelError(null);
    setModelSaving(true);
    let saved = false;
    try {
      saved = await props.onReviewModel(value === "" ? null : value);
    } catch {
      saved = false;
    } finally {
      setModelSaving(false);
    }
    if (!saved) {
      setModelError("settings.approvals.model.error");
      if (reviewSelect) reviewSelect.value = props.reviewModelConfigured ?? "";
    }
  }

  createEffect(
    () => props.shown,
    (shown) => {
      if (!shown) {
        setApprovalError(null);
        setModeDraft(null);
        setRemovingRule(null);
        setRuleError(null);
        setArmedRule(null);
        setModelError(null);
        setPolicyDraft(null);
        setPolicyError(null);
        setAdding(null);
        setDraftText("");
        setExceptionError(null);
        setAdvancedOpen(false);
        setRuleFormError(null);
      }
    },
  );

  const personalComputers = createMemo(() =>
    props.computers.filter(
      (computer) =>
        computer.owner === props.account.id &&
        (computer.kind === "local" || computer.kind === "ssh"),
    ),
  );

  function policyOf(computer: Computer): LocalExecutionPolicy {
    const draft = policyDraft();
    if (draft !== null && draft.computer === computer.id) return draft.policy;
    return recordedExecutionPolicy(computer);
  }

  async function choosePolicy(computer: Computer, policy: LocalExecutionPolicy) {
    if (props.busy || policyDraft()?.computer === computer.id || policyOf(computer) === policy) {
      return;
    }
    setPolicyError(null);
    setPolicyDraft({ computer: computer.id, policy });
    let saved = false;
    try {
      saved = await props.onSetExecutionPolicy(computer, policy);
    } catch {
      saved = false;
    }
    setPolicyDraft((current) => (current?.computer === computer.id ? null : current));
    if (!saved) setPolicyError("settings.approvals.computers.policy.error");
  }

  const paymentsException = () =>
    props.approvalExceptions.find((exception) => exception.id === BUILTIN_PAYMENTS);

  const customExceptions = (effect: "ask" | "allow") =>
    props.approvalExceptions.filter(
      (exception) => exception.id !== BUILTIN_PAYMENTS && exception.effect === effect,
    );

  const deterministicItems = (effect: Rule["effect"]) =>
    groupRulesForDisplay(
      props.rules.filter((rule) => rule.effect === effect),
      props.bots,
    );

  const botOf = (rule: Rule) => props.bots.find((bot) => bot.id === rule.bot);
  const botNameOf = (rule: Rule) => botOf(rule)?.name ?? rule.bot;
  const presentationOf = (item: DisplayedRuleItem) =>
    presentRuleItem(item, {
      bots: props.bots,
      computers: props.computers,
      users: props.users,
      accountId: props.account.id,
    });
  const ruleItemKey = (item: DisplayedRuleItem) => item.ruleIds.join("|");

  function ruleIssueText(issue: RuleTargetIssue): string {
    switch (issue) {
      case "gone":
        return t("botGrants.rules.saved.gone");
      case "unpaired":
        return t("botGrants.rules.saved.unpaired");
      case "revoked":
        return t("botGrants.rules.saved.revoked");
      case "ssh-unbound":
        return t("botGrants.rules.saved.sshUnbound");
    }
  }

  function ruleRow(item: DisplayedRuleItem) {
    const key = ruleItemKey(item);
    const pending = () => removingRule() === key;
    const text = () => presentationOf(item);
    const issues = () => {
      const found: RuleTargetIssue[] = [];
      for (const rule of item.rules) {
        const issue = ruleIssueOf(botOf(rule), rule, props.computers);
        if (issue !== null && !found.includes(issue)) found.push(issue);
      }
      return found;
    };
    let removeButton: HTMLButtonElement | undefined;
    return (
      <div class="row approvals-rule" aria-busy={pending() ? "true" : undefined}>
        <span class="row__text">
          <span class={item.rule.server ? "row__name mono" : "row__name"}>{text().label}</span>
          <span class="row__meta">{botNameOf(item.rule)}</span>
          <Show when={text().author}>
            {(author) => (
              <span class="row__meta">
                {t("settings.approvals.rules.author", { name: author() })}
              </span>
            )}
          </Show>
          <For each={issues()}>
            {(issue) => (
              <span class="row__meta row__warning">
                <Icon name="alert" size="sm" />
                {ruleIssueText(issue)}
              </span>
            )}
          </For>
          <Show when={pending()}>
            <span class="row__meta">{t("settings.approvals.rules.removing")}</span>
          </Show>
        </span>
        <Show when={armedRule() !== key}>
          <IconButton
            ref={(element) => {
              removeButton = element;
            }}
            icon="x"
            label={text().removeLabel}
            tone="danger-hover"
            disabled={props.busy || removingRule() !== null}
            onClick={() => setArmedRule(key)}
          />
        </Show>
        <InlineConfirm
          armed={armedRule() === key}
          hiddenTrigger
          label={text().removeLabel}
          confirmLabel={removeConfirmLabel(item)}
          hint={removeConfirmHint(item)}
          disabled={props.busy || pending()}
          working={pending()}
          fallback={() => removeButton}
          onArm={() => setArmedRule(key)}
          onCancel={() => setArmedRule(null)}
          onConfirm={() => removeItem(item)}
        />
      </div>
    );
  }

  async function removeItem(item: DisplayedRuleItem) {
    if (props.busy || removingRule() !== null) return;
    setRuleError(null);
    setRemovingRule(ruleItemKey(item));
    let removed = false;
    try {
      removed = await props.onRemoveRules(item.ruleIds);
    } catch {
      removed = false;
    } finally {
      setRemovingRule(null);
    }
    setArmedRule(null);
    if (!removed) setRuleError("settings.approvals.rules.removeError");
  }

  const removeConfirmLabel = (item: DisplayedRuleItem) =>
    t(
      item.kind === "single"
        ? "settings.approvals.rules.remove"
        : "settings.approvals.rules.removeFamily",
    );
  const removeConfirmHint = (item: DisplayedRuleItem) =>
    t(
      item.kind === "single"
        ? "settings.approvals.rules.removeHint"
        : "settings.approvals.rules.removeFamilyHint",
    );

  async function toggleException(exception: ApprovalExceptionView | null) {
    if (props.busy || togglingException() !== null) return;
    setExceptionError(null);
    const id = exception?.id ?? BUILTIN_PAYMENTS;
    const next = !(exception?.enabled ?? true);
    setTogglingException(id);
    let saved = false;
    try {
      saved = await props.onToggleException(id, next);
    } catch {
      saved = false;
    } finally {
      setTogglingException(null);
    }
    if (!saved) {
      setExceptionError({ effect: "ask", key: "settings.approvals.exceptions.toggleError" });
    }
  }

  async function removeException(exception: ApprovalExceptionView) {
    if (props.busy || removingException() !== null) return;
    setExceptionError(null);
    setRemovingException(exception.id);
    let removed = false;
    try {
      removed = await props.onRemoveException(exception.id);
    } catch {
      removed = false;
    } finally {
      setRemovingException(null);
    }
    if (!removed) {
      setExceptionError({
        effect: exception.effect,
        key: "settings.approvals.exceptions.removeError",
      });
    }
  }

  function openAdd(effect: "ask" | "allow") {
    setAdding(effect);
    setDraftText("");
    setExceptionError(null);
  }

  function closeAdd() {
    setAdding(null);
    setDraftText("");
    setExceptionError(null);
  }

  async function submitException(effect: "ask" | "allow") {
    const text = draftText().trim();
    if (text === "" || props.busy || exceptionSaving()) return;
    if (Array.from(text).length > 200) {
      setExceptionError({ effect, key: "settings.approvals.exceptions.tooLong" });
      return;
    }
    setExceptionError(null);
    setExceptionSaving(true);
    let saved = false;
    try {
      saved = await props.onAddException(effect, text);
    } catch {
      saved = false;
    } finally {
      setExceptionSaving(false);
    }
    if (saved) {
      setAdding(null);
      setDraftText("");
    } else {
      setExceptionError({ effect, key: "settings.approvals.exceptions.addError" });
    }
  }

  function exceptionAddControl(effect: "ask" | "allow") {
    const inputName = effect === "ask" ? "approval_exception_ask" : "approval_exception_allow";
    const placeholder = t(
      effect === "ask"
        ? "settings.approvals.exceptions.placeholder.ask"
        : "settings.approvals.exceptions.placeholder.allow",
    );
    return (
      <Show
        when={adding() === effect}
        fallback={
          <Button variant="quiet" size="sm" onClick={() => openAdd(effect)}>
            {t("settings.approvals.exceptions.add")}
          </Button>
        }
      >
        <div class="row approvals-exception approvals-exception--editor">
          <div class="row__text approvals-exception__editor">
            <Input
              name={inputName}
              value={draftText()}
              maxlength={200}
              placeholder={placeholder}
              ariaLabel={placeholder}
              disabled={props.busy || exceptionSaving()}
              onInput={(event) => setDraftText(event.currentTarget.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  event.preventDefault();
                  void submitException(effect);
                }
              }}
            />
            <span class="field__hint">{t("settings.approvals.exceptions.limit")}</span>
          </div>
          <div class="row__actions">
            <Button variant="quiet" size="sm" disabled={exceptionSaving()} onClick={closeAdd}>
              {t("common.cancel")}
            </Button>
            <Button
              variant="primary"
              size="sm"
              disabled={props.busy || exceptionSaving() || draftText().trim() === ""}
              onClick={() => void submitException(effect)}
            >
              {t("common.save")}
            </Button>
          </div>
        </div>
      </Show>
    );
  }

  function exceptionRow(exception: ApprovalExceptionView) {
    const removing = () => removingException() === exception.id;
    return (
      <div class="row approvals-exception" aria-busy={removing() ? "true" : undefined}>
        <span class="row__text">
          <span class="row__name">{exception.text}</span>
        </span>
        <IconButton
          icon="x"
          label={t("settings.approvals.exceptions.remove")}
          tone="danger-hover"
          disabled={props.busy || removingException() !== null}
          loading={removing()}
          onClick={() => void removeException(exception)}
        />
      </div>
    );
  }

  const ownerBots = createMemo(() => props.bots.filter((bot) => bot.owner === props.account.id));
  const chosenRuleBot = () => {
    const available = ownerBots();
    return available.some((bot) => bot.id === ruleBot()) ? ruleBot() : (available[0]?.id ?? "");
  };
  const selectedRuleBot = () => ownerBots().find((bot) => bot.id === chosenRuleBot());
  const ruleComputerTargets = createMemo(() => {
    const bot = selectedRuleBot();
    return bot ? ruleTargets(bot, props.computers) : [];
  });
  const showRuleComputer = () => {
    const bot = selectedRuleBot();
    const targets = ruleComputerTargets();
    const first = targets[0];
    return (
      bot !== undefined && first !== undefined && (targets.length > 1 || first.id !== bot.computer)
    );
  };
  const chosenRuleComputer = () => {
    const targets = ruleComputerTargets();
    const first = targets[0];
    if (first === undefined) return "";
    return targets.some((computer) => computer.id === ruleComputer()) ? ruleComputer() : first.id;
  };

  async function submitRule(event?: SubmitEvent) {
    event?.preventDefault();
    if (props.busy || ruleSaving() || chosenRuleBot() === "" || ruleTool() === "") return;
    const tool = ruleTool().trim();
    const command = tool === "shell" ? ruleCommand().trim() : "";
    const files = tool === "read_file" || tool === "write_file" || tool === "list_files";
    const path = files ? rulePath().trim() : "";
    const computer = showRuleComputer() ? chosenRuleComputer() : "";
    setRuleFormError(null);
    setRuleSaving(true);
    let saved = false;
    try {
      saved = await props.onAddRule({
        bot: chosenRuleBot(),
        effect: ruleEffect(),
        tool,
        command_prefix: command === "" ? null : command,
        path_prefix: path === "" ? null : path,
        ...(computer !== "" ? { computer } : {}),
      });
    } catch {
      saved = false;
    } finally {
      setRuleSaving(false);
    }
    if (saved) {
      setRuleCommand("");
      setRulePath("");
    } else {
      setRuleFormError("settings.approvals.advanced.error");
    }
  }

  return (
    <Show when={props.shown}>
      <section class="settings-section">
        <h2 class="settings-section__title">{t("settings.section.approvals")}</h2>

        {/* Section 1: Approval mode (Standard -> Auto review -> Minimal prompts) */}
        <div class="settings-group">
          <h3 class="settings-group__title">{t("settings.approvals.mode.title")}</h3>
          <fieldset ref={approvalGroup} class="approvals-mode-fieldset">
            <legend class="sr-only">{t("settings.approvals.mode.title")}</legend>
            <div class="rows">
              <For each={APPROVAL_ORDER}>
                {(mode) => (
                  <div class="approvals-mode-item">
                    <Radio
                      class="row settings-choice"
                      name="approval_mode"
                      value={mode}
                      checked={activeMode() === mode}
                      disabled={props.busy}
                      onChange={() => void chooseApprovalMode(mode)}
                    >
                      <span class="settings-choice__icon">
                        <Icon name={APPROVAL_CHOICES[mode].icon} size="sm" />
                      </span>
                      <span class="row__text">
                        <span class="row__name">{t(APPROVAL_CHOICES[mode].label)}</span>
                        <span class="row__meta">{hintOf(mode)}</span>
                      </span>
                    </Radio>

                    <Show when={mode === "auto" && props.approvalMode === "auto"}>
                      <div class="approvals-auto-nested">
                        <div class="approvals-model">
                          <DetailRow
                            label={t("settings.approvals.model.title")}
                            note={
                              props.soloLocal ? undefined : t("settings.approvals.model.spaceScope")
                            }
                            class="detail-row--inline"
                          >
                            <Show
                              when={props.account.is_admin}
                              fallback={
                                <span class="approvals-model__value">
                                  {currentLine() ?? t("settings.approvals.model.none")}
                                </span>
                              }
                            >
                              <div class="approvals-model__control">
                                <Select
                                  ref={(element) => {
                                    reviewSelect = element;
                                  }}
                                  inline
                                  size="sm"
                                  name="space_review_model"
                                  ariaLabel={t("settings.approvals.model.select")}
                                  value={props.reviewModelConfigured ?? ""}
                                  disabled={props.busy || modelSaving()}
                                  onChange={(event) =>
                                    void chooseReviewModel(event.currentTarget.value)
                                  }
                                >
                                  <option value="">{t("settings.approvals.model.follow")}</option>
                                  <For each={usableReviewModels()}>
                                    {(model) => (
                                      <option value={model.id}>
                                        {model.display_name ?? model.name}
                                      </option>
                                    )}
                                  </For>
                                  <Show when={orphanReviewModel()}>
                                    {(model) => (
                                      <option value={model()}>
                                        {t("settings.approvals.model.configured", {
                                          model: model(),
                                        })}
                                      </option>
                                    )}
                                  </Show>
                                </Select>
                                <Show when={currentLine()}>
                                  {(line) => <span class="approvals-model__value">{line()}</span>}
                                </Show>
                              </div>
                            </Show>
                          </DetailRow>
                          <Show when={modelWarning()}>
                            {(text) => <Banner tone="warning">{text()}</Banner>}
                          </Show>
                          <Show when={modelError()}>
                            {(key) => (
                              <p class="field__error" role="alert">
                                {t(key())}
                              </p>
                            )}
                          </Show>
                        </div>

                        <div class="approvals-auto-allow">
                          <h4 class="approvals-subhead">
                            {t("settings.approvals.exceptions.allow.title")}
                          </h4>
                          <Show when={customExceptions("allow").length > 0}>
                            <div class="rows">
                              <For each={customExceptions("allow")}>
                                {(exception) => exceptionRow(exception)}
                              </For>
                            </div>
                          </Show>
                          <div class="approvals-exception-add">{exceptionAddControl("allow")}</div>
                          <Show
                            when={
                              exceptionError()?.effect === "allow" ? exceptionError()?.key : null
                            }
                          >
                            {(key) => (
                              <p class="field__error" role="alert">
                                {t(key())}
                              </p>
                            )}
                          </Show>
                        </div>
                      </div>
                    </Show>

                    <Show
                      when={
                        mode === "auto" &&
                        props.approvalMode !== "auto" &&
                        customExceptions("allow").length > 0
                      }
                    >
                      <div class="approvals-auto-nested approvals-auto-nested--inactive">
                        <div class="approvals-auto-saved-head">
                          <span class="row__meta">
                            {t("settings.approvals.exceptions.allow.autoOnly")}
                          </span>
                          <Button
                            variant="quiet"
                            size="sm"
                            disabled={props.busy}
                            onClick={() => void chooseApprovalMode("auto")}
                          >
                            {t("settings.approvals.exceptions.allow.switchAuto")}
                          </Button>
                        </div>
                        <div class="rows">
                          <For each={customExceptions("allow")}>
                            {(exception) => exceptionRow(exception)}
                          </For>
                        </div>
                        <Show
                          when={exceptionError()?.effect === "allow" ? exceptionError()?.key : null}
                        >
                          {(key) => (
                            <p class="field__error" role="alert">
                              {t(key())}
                            </p>
                          )}
                        </Show>
                      </div>
                    </Show>
                  </div>
                )}
              </For>
            </div>
          </fieldset>
          <Show when={approvalError()}>{(key) => <Banner tone="error">{t(key())}</Banner>}</Show>
        </div>

        {/* Section 2: Personal Computers */}
        <Show when={personalComputers().length > 0}>
          <div class="settings-group">
            <h3 class="settings-group__title">{t("settings.approvals.computers.title")}</h3>
            <div class="rows">
              <For each={personalComputers()}>
                {(computer) => {
                  const name = () => computerDisplayName(computer, props.computers);
                  const policy = () => policyOf(computer);
                  const checked = () => policy() === "allow";
                  const meta = () => {
                    const tags: string[] = [];
                    if (computer.kind === "local" && policy() === "ask_first") {
                      tags.push(t("settings.approvals.computers.askFirstTag"));
                    }
                    if (
                      computer.kind === "local" &&
                      props.approvalMode === "never_ask" &&
                      policy() !== "allow"
                    ) {
                      tags.push(t("settings.approvals.computers.directUnderMinimal"));
                    }
                    return tags.length > 0 ? tags.join(" · ") : null;
                  };
                  return (
                    <div class="row approvals-computer">
                      <span class="row__text">
                        <span class="row__name approvals-computer__name">
                          {name()}
                          <span class="approvals-computer__state">
                            {" "}
                            · {t(computer.online ? "chat.online" : "chat.offline")}
                          </span>
                        </span>
                        <Show when={meta()}>{(tag) => <span class="row__meta">{tag()}</span>}</Show>
                      </span>
                      <div class="row__actions">
                        <Switch
                          checked={checked()}
                          disabled={props.busy || policyDraft()?.computer === computer.id}
                          ariaLabel={t("settings.approvals.computers.directToggleFor", {
                            name: name(),
                          })}
                          onChange={(next) =>
                            void choosePolicy(computer, next ? "allow" : "ask_every")
                          }
                        >
                          <span class="approvals-computer__toggle-label" aria-hidden="true">
                            {t("settings.approvals.computers.directToggle")}
                          </span>
                        </Switch>
                        <IconButton
                          icon="gear"
                          size="sm"
                          label={t("settings.approvals.computers.open")}
                          onClick={() => props.onOpenComputer(computer.id)}
                        />
                      </div>
                    </div>
                  );
                }}
              </For>
            </div>
            <Show when={policyError()}>
              {(key) => (
                <p class="field__error" role="alert">
                  {t(key())}
                </p>
              )}
            </Show>
          </div>
        </Show>

        {/* Section 3: Always ask me */}
        <div class="settings-group">
          <h3 class="settings-group__title">{t("settings.approvals.exceptions.ask.title")}</h3>
          <Show when={props.rulesStatus === "error"}>
            <Banner
              tone="error"
              retryLabel={t("common.retry")}
              onRetry={() => void props.onRefreshRules()}
            >
              {t("settings.read.error")}
            </Banner>
          </Show>

          <div class="rows">
            <div class="row approvals-exception">
              <span class="row__text">
                <span class="row__name">{t("settings.approvals.exceptions.payments")}</span>
              </span>
              <Switch
                checked={paymentsException()?.enabled ?? true}
                disabled={props.busy || togglingException() !== null}
                ariaLabel={t("settings.approvals.exceptions.payments")}
                onChange={() => void toggleException(paymentsException() ?? null)}
              />
            </div>
            <For each={customExceptions("ask")}>{(exception) => exceptionRow(exception)}</For>
            <For each={deterministicItems("ask")}>{(item) => ruleRow(item)}</For>
          </div>
          <div class="approvals-exception-add">{exceptionAddControl("ask")}</div>
          <Show when={exceptionError()?.effect === "ask" ? exceptionError()?.key : null}>
            {(key) => (
              <p class="field__error" role="alert">
                {t(key())}
              </p>
            )}
          </Show>
          <Show when={ruleError()}>{(key) => <Banner tone="error">{t(key())}</Banner>}</Show>
        </div>

        {/* Section 4: Remembered allows (only shown when non-empty) */}
        <Show when={deterministicItems("allow").length > 0}>
          <div class="settings-group">
            <h3 class="settings-group__title">{t("settings.approvals.remembered.title")}</h3>
            <div class="rows">
              <For each={deterministicItems("allow")}>{(item) => ruleRow(item)}</For>
            </div>
          </div>
        </Show>

        {/* Section 5: Advanced */}
        <div class="settings-group">
          <Disclosure
            class="settings-fold"
            summaryClass="settings-fold__summary"
            open={advancedOpen()}
            onToggle={setAdvancedOpen}
            summary={
              <span class="settings-fold__label">{t("settings.approvals.advanced.title")}</span>
            }
          >
            <Show when={advancedOpen()}>
              <form
                class="approvals-rule-form"
                onSubmit={(event) => {
                  event.preventDefault();
                  void submitRule();
                }}
              >
                <div class="approvals-rule-form__row">
                  <Field label={t("settings.approvals.advanced.bot")} forId="approval-rule-bot">
                    <Select
                      id="approval-rule-bot"
                      name="rule_bot"
                      value={chosenRuleBot()}
                      disabled={props.busy || ruleSaving()}
                      onChange={(event) => setRuleBot(event.currentTarget.value)}
                    >
                      <Show when={ownerBots().length === 0}>
                        <option value="">{t("settings.approvals.advanced.bot.choose")}</option>
                      </Show>
                      <For each={ownerBots()}>
                        {(bot) => <option value={bot.id}>{bot.name}</option>}
                      </For>
                    </Select>
                  </Field>
                  <Show when={showRuleComputer()}>
                    <Field label={t("bot.section.computer")} forId="approval-rule-computer">
                      <Select
                        id="approval-rule-computer"
                        name="rule_computer"
                        value={chosenRuleComputer()}
                        disabled={props.busy || ruleSaving()}
                        onChange={(event) => setRuleComputer(event.currentTarget.value)}
                      >
                        <For each={ruleComputerTargets()}>
                          {(computer) => (
                            <option value={computer.id}>
                              {computerDisplayName(computer, props.computers)}
                            </option>
                          )}
                        </For>
                      </Select>
                    </Field>
                  </Show>
                  <Field label={t("bot.rules.effect")}>
                    <SegmentedControl<Rule["effect"]>
                      label={t("bot.rules.effect")}
                      value={ruleEffect()}
                      items={[
                        { value: "ask", label: t("bot.rules.effect.ask") },
                        { value: "allow", label: t("bot.rules.effect.allow") },
                      ]}
                      onChange={setRuleEffect}
                    />
                  </Field>
                  <Field label={t("bot.rules.tool")} forId="approval-rule-tool">
                    <Select
                      id="approval-rule-tool"
                      name="rule_tool"
                      value={ruleTool()}
                      disabled={props.busy || ruleSaving()}
                      onChange={(event) => setRuleTool(event.currentTarget.value)}
                    >
                      <option value="">{t("bot.rules.tool.choose")}</option>
                      <For each={RULE_TOOLS}>
                        {(tool) => <option value={tool}>{toolDisplayName(tool)}</option>}
                      </For>
                    </Select>
                  </Field>
                </div>
                <Show when={ruleTool() === "shell"}>
                  <Field label={t("bot.rules.commandPrefix")} forId="approval-rule-command">
                    <Input
                      id="approval-rule-command"
                      class="mono"
                      name="rule_command"
                      placeholder="git"
                      value={ruleCommand()}
                      disabled={props.busy || ruleSaving()}
                      onInput={(event) => setRuleCommand(event.currentTarget.value)}
                    />
                  </Field>
                </Show>
                <Show
                  when={
                    ruleTool() === "read_file" ||
                    ruleTool() === "write_file" ||
                    ruleTool() === "list_files"
                  }
                >
                  <Field label={t("bot.rules.pathPrefix")} forId="approval-rule-path">
                    <Input
                      id="approval-rule-path"
                      class="mono"
                      name="rule_path"
                      placeholder="/data"
                      value={rulePath()}
                      disabled={props.busy || ruleSaving()}
                      onInput={(event) => setRulePath(event.currentTarget.value)}
                    />
                  </Field>
                </Show>
                <Show when={ruleFormError()}>
                  {(key) => (
                    <p class="field__error" role="alert">
                      {t(key())}
                    </p>
                  )}
                </Show>
                <div class="approvals-rule-form__foot">
                  <Button
                    variant="primary"
                    type="submit"
                    disabled={
                      props.busy ||
                      ruleSaving() ||
                      ownerBots().length === 0 ||
                      chosenRuleBot() === "" ||
                      ruleTool() === ""
                    }
                  >
                    {ruleSaving() ? t("bot.rules.adding") : t("bot.rules.add")}
                  </Button>
                </div>
              </form>
            </Show>
          </Disclosure>
        </div>
      </section>
    </Show>
  );
}
