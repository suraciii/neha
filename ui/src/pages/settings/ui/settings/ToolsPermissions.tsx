import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type { Account, Bot, Computer, Rule, User } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { computerDisplayName } from "@/shared/lib/computers";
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
import ConfirmDialog from "@/shared/ui/ConfirmDialog";
import { Input } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import type { SettingsReadStatus } from "../../model/store";
import PermissionChoice from "./PermissionChoice";

const ACTION_KEYS: Record<string, MessageKey> = {
  read_file: "settings.approvals.tools.action.read",
  write_file: "settings.approvals.tools.action.write",
  list_files: "settings.approvals.tools.action.list",
  shell: "settings.approvals.tools.action.shell",
};

const EFFECTS = [
  { value: "ask", label: "settings.approvals.tools.effect.ask" },
  { value: "allow", label: "settings.approvals.tools.effect.allow" },
] as const;

export interface ToolsDraftState {
  dirty: boolean;
  saving: boolean;
}

interface ToolsPermissionsProps {
  rules: Rule[];
  rulesStatus: SettingsReadStatus;
  bots: Bot[];
  computers: Computer[];
  users: User[];
  account: Account;
  busy: boolean;
  onAddRule: (rule: {
    bot: string;
    effect: Rule["effect"];
    tool: string;
    command_prefix: string | null;
    path_prefix: string | null;
    computer?: string | null;
  }) => Promise<boolean>;
  onRemoveRules: (rules: string[]) => Promise<boolean>;
  onRefreshRules: () => Promise<void>;
  onState: (state: ToolsDraftState) => void;
  onLayerChange: (open: boolean) => void;
  discardToken?: number;
}

interface RuleDraft {
  bot: string;
  computer: string;
  effect: Rule["effect"];
  tool: string;
  prefix: string;
}

// The tool permissions page: the lasting per-Bot rules the Space stores, in
// the same display vocabulary as the Bot panel, then the one form that writes
// the four deterministic file and command rules. Creating an unprefixed Allow
// is a broad grant; it asks once more before it is written.
export default function ToolsPermissions(props: ToolsPermissionsProps) {
  const [botId, setBotId] = createSignal("");
  const [computerId, setComputerId] = createSignal("");
  const [action, setAction] = createSignal<string>("read_file");
  const [effect, setEffect] = createSignal<Rule["effect"]>("ask");
  // Command and path prefixes are separate: switching between commands and
  // files and back never turns one kind of grant into the other's text.
  const [commandPrefix, setCommandPrefix] = createSignal("");
  const [pathPrefix, setPathPrefix] = createSignal("");
  const [touched, setTouched] = createSignal(false);
  const [saving, setSaving] = createSignal(false);
  const [formError, setFormError] = createSignal<MessageKey | null>(null);
  const [broad, setBroad] = createSignal<RuleDraft | null>(null);
  const [openChoice, setOpenChoice] = createSignal<string | null>(null);
  const [armedRule, setArmedRule] = createSignal<string | null>(null);
  const [removingRule, setRemovingRule] = createSignal<string | null>(null);
  const [ruleError, setRuleError] = createSignal<MessageKey | null>(null);

  const ownerBots = createMemo(() => props.bots.filter((bot) => bot.owner === props.account.id));
  const defaultBot = () =>
    ownerBots().find((bot) => ruleTargets(bot, props.computers).length > 0) ??
    ownerBots()[0] ??
    null;
  const selectedBot = () =>
    botId() === "" ? defaultBot() : (ownerBots().find((bot) => bot.id === botId()) ?? null);
  const targets = createMemo(() => {
    const bot = selectedBot();
    return bot === null ? [] : ruleTargets(bot, props.computers);
  });
  const noComputer = () => selectedBot() !== null && targets().length === 0;
  const selectedComputer = () =>
    computerId() === ""
      ? (targets()[0] ?? null)
      : (targets().find((computer) => computer.id === computerId()) ?? null);

  const isShell = () => action() === "shell";
  const prefix = () => (isShell() ? commandPrefix() : pathPrefix());
  const setPrefixValue = (value: string) => {
    if (isShell()) setCommandPrefix(value);
    else setPathPrefix(value);
  };
  // The defaults are frozen the first time the form changes, so a Bot or a
  // Computer that later disappears cannot silently become another one.
  function lockSelection() {
    const bot = selectedBot();
    if (botId() === "" && bot !== null) setBotId(bot.id);
    const computer = selectedComputer();
    if (computerId() === "" && computer !== null) setComputerId(computer.id);
  }
  function markTouched() {
    lockSelection();
    setTouched(true);
  }
  const botValue = () => (botId() !== "" ? botId() : (selectedBot()?.id ?? ""));
  const computerValue = () => (computerId() !== "" ? computerId() : (selectedComputer()?.id ?? ""));
  const prefixLabel = () =>
    t(isShell() ? "settings.approvals.tools.commandPrefix" : "settings.approvals.tools.pathPrefix");

  const duplicate = createMemo(() => {
    const bot = selectedBot();
    const computer = selectedComputer();
    if (bot === null || computer === null) return false;
    const value = prefix().trim();
    return props.rules.some((rule) => {
      // Match the Space's rule identity. Other authors' rules are visible
      // here, and a legacy unbound rule cannot cover an SSH Home.
      if (rule.user !== props.account.id || rule.computer !== computer.id) return false;
      if (rule.bot !== bot.id || rule.effect !== effect() || rule.tool !== action()) return false;
      if (rule.server != null || rule.skill != null || rule.script != null || rule.screen) {
        return false;
      }
      return (
        (rule.command_prefix ?? "") === (isShell() ? value : "") &&
        (rule.path_prefix ?? "") === (isShell() ? "" : value)
      );
    });
  });

  const note = (): { text: string; error: boolean } => {
    if (duplicate()) return { text: t("settings.approvals.tools.duplicate"), error: true };
    const value = prefix().trim();
    if (value !== "") {
      return {
        text: t(
          isShell()
            ? "settings.approvals.tools.restrict.command"
            : "settings.approvals.tools.restrict.path",
          { prefix: value },
        ),
        error: false,
      };
    }
    return {
      text: t(
        isShell() ? "settings.approvals.tools.all.command" : "settings.approvals.tools.all.path",
      ),
      error: false,
    };
  };

  const dirty = () => touched() || commandPrefix().trim() !== "" || pathPrefix().trim() !== "";
  const savingState = () => props.busy || saving();
  const botUnavailable = () => botId() !== "" && selectedBot() === null;
  const computerUnavailable = () => computerId() !== "" && selectedComputer() === null;
  const canSave = () =>
    !savingState() && selectedBot() !== null && selectedComputer() !== null && !duplicate();

  function reset() {
    setBotId("");
    setComputerId("");
    setAction("read_file");
    setEffect("ask");
    setCommandPrefix("");
    setPathPrefix("");
    setTouched(false);
    setFormError(null);
    setBroad(null);
    setArmedRule(null);
    setRuleError(null);
  }

  createEffect(
    () => ({
      report: props.onState,
      state: {
        dirty: dirty(),
        saving: saving() || removingRule() !== null,
      },
    }),
    ({ report, state }) => {
      report(state);
    },
  );

  createEffect(
    () => ({
      open: broad() !== null || armedRule() !== null || openChoice() !== null,
      report: props.onLayerChange,
    }),
    ({ open, report }) => {
      report?.(open);
    },
  );

  // The shell's discard confirmation clears the page. A new token means the
  // User chose Discard, never that a save succeeded.
  let seenDiscard: number | undefined;
  createEffect(
    () => Number(props.discardToken ?? 0),
    (token) => {
      if (seenDiscard === undefined) {
        seenDiscard = token;
        return;
      }
      if (token === seenDiscard) return;
      seenDiscard = token;
      reset();
    },
  );

  function choiceLayer(name: string, open: boolean) {
    if (open) {
      setBroad(null);
      setArmedRule(null);
      setOpenChoice(name);
      return;
    }
    setOpenChoice((current) => (current === name ? null : current));
  }

  function draft(): RuleDraft | null {
    const bot = selectedBot();
    const computer = selectedComputer();
    if (bot === null || computer === null) return null;
    return {
      bot: bot.id,
      computer: computer.id,
      effect: effect(),
      tool: action(),
      prefix: prefix().trim(),
    };
  }

  async function save(rule: RuleDraft) {
    if (savingState()) return;
    const bot = selectedBot();
    const computer = selectedComputer();
    if (bot === null || computer === null) {
      setBroad(null);
      setFormError(
        botUnavailable()
          ? "settings.approvals.tools.botGone"
          : "settings.approvals.tools.computerGone",
      );
      return;
    }
    if (duplicate()) {
      setBroad(null);
      setFormError("settings.approvals.tools.duplicate");
      return;
    }
    if (rule.bot !== bot.id || rule.computer !== computer.id) {
      setBroad(null);
      setFormError("settings.approvals.tools.addError");
      return;
    }
    setFormError(null);
    setSaving(true);
    let saved = false;
    try {
      saved = await props.onAddRule({
        bot: rule.bot,
        effect: rule.effect,
        tool: rule.tool,
        command_prefix: rule.tool === "shell" ? (rule.prefix === "" ? null : rule.prefix) : null,
        path_prefix: rule.tool === "shell" ? null : rule.prefix === "" ? null : rule.prefix,
        computer: rule.computer,
      });
    } catch {
      saved = false;
    } finally {
      setSaving(false);
    }
    if (saved) {
      reset();
    } else {
      setFormError("settings.approvals.tools.addError");
    }
  }

  function submit(event: SubmitEvent) {
    event.preventDefault();
    if (!canSave()) return;
    const rule = draft();
    if (rule === null) return;
    if (rule.effect === "allow" && rule.prefix === "") {
      setArmedRule(null);
      setBroad(rule);
      return;
    }
    void save(rule);
  }

  const broadTitle = (tool: string): MessageKey => {
    switch (tool) {
      case "shell":
        return "settings.approvals.tools.broadTitle.command";
      case "read_file":
        return "settings.approvals.tools.broadTitle.read";
      case "write_file":
        return "settings.approvals.tools.broadTitle.write";
      default:
        return "settings.approvals.tools.broadTitle.list";
    }
  };

  const botOf = (rule: Rule) => props.bots.find((bot) => bot.id === rule.bot);
  const botNameOf = (rule: Rule) => botOf(rule)?.name ?? rule.bot;
  const botNameById = (id: string) => props.bots.find((bot) => bot.id === id)?.name ?? id;
  const computerNameById = (id: string) => {
    const known = props.computers.find((computer) => computer.id === id);
    return known === undefined
      ? t("botGrants.rules.saved.goneComputer")
      : computerDisplayName(known, props.computers);
  };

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

  const displayItems = createMemo(() => groupRulesForDisplay(props.rules, props.bots));
  const itemKey = (item: DisplayedRuleItem) => item.ruleIds.join("|");
  const presentationOf = (item: DisplayedRuleItem) =>
    presentRuleItem(item, {
      bots: props.bots,
      computers: props.computers,
      users: props.users,
      accountId: props.account.id,
    });

  function issuesOf(item: DisplayedRuleItem): RuleTargetIssue[] {
    const found: RuleTargetIssue[] = [];
    for (const rule of item.rules) {
      const issue = ruleIssueOf(botOf(rule), rule, props.computers);
      if (issue !== null && !found.includes(issue)) found.push(issue);
    }
    return found;
  }

  function coveredComputer(item: DisplayedRuleItem): string | null {
    const rule = item.rule;
    const bot = botOf(rule);
    return rule.computer ?? rule.app_computer ?? bot?.computer ?? null;
  }

  function metaOf(item: DisplayedRuleItem): string {
    const rule = item.rule;
    const computer = coveredComputer(item);
    const known = computer === null ? null : props.computers.find((item) => item.id === computer);
    const computerName =
      known !== undefined && known !== null
        ? computerDisplayName(known, props.computers)
        : computer === null
          ? null
          : t("botGrants.rules.saved.goneComputer");
    return computerName === null ? botNameOf(rule) : `${botNameOf(rule)} · ${computerName}`;
  }

  const actionLabel = (tool: string) => {
    const key = ACTION_KEYS[tool];
    return key ? t(key) : toolDisplayName(tool);
  };

  function labelOf(item: DisplayedRuleItem) {
    const rule = item.rule;
    if (
      item.kind === "single" &&
      rule.server == null &&
      rule.skill == null &&
      ACTION_KEYS[rule.tool] !== undefined
    ) {
      const prefixValue = rule.tool === "shell" ? rule.command_prefix : rule.path_prefix;
      return (
        <>
          <span class="approvals-row__label">
            {t(`settings.approvals.tools.effect.${rule.effect}`)} · {actionLabel(rule.tool)}
            <Show when={prefixValue}>
              {(value) => <code class="approvals-rule-row__prefix">{value()}</code>}
            </Show>
          </span>
          <span class="approvals-row__hint">{metaOf(item)}</span>
          <Show when={presentationOf(item).author}>
            {(author) => (
              <span class="approvals-row__hint">
                {t("settings.approvals.rules.author", { name: author() })}
              </span>
            )}
          </Show>
        </>
      );
    }
    return (
      <>
        <span class="approvals-row__label">
          {t(`settings.approvals.tools.effect.${rule.effect}`)} · {presentationOf(item).label}
        </span>
        <Show when={presentationOf(item).author}>
          {(author) => (
            <span class="approvals-row__hint">
              {t("settings.approvals.rules.author", { name: author() })}
            </span>
          )}
        </Show>
        <span class="approvals-row__hint">{botNameOf(rule)}</span>
      </>
    );
  }

  async function removeItem(item: DisplayedRuleItem) {
    if (props.busy || removingRule() !== null) return;
    setRuleError(null);
    setRemovingRule(itemKey(item));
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

  function ruleRow(item: DisplayedRuleItem) {
    const key = itemKey(item);
    const pending = () => removingRule() === key;
    let removeButton: HTMLButtonElement | undefined;
    return (
      <div class="approvals-rule-row" aria-busy={pending() ? "true" : undefined}>
        <span class="approvals-rule-row__copy">
          {labelOf(item)}
          <For each={issuesOf(item)}>
            {(issue) => (
              <span class="approvals-row__hint approvals-rule-row__issue">
                <Icon name="alert" size="sm" />
                {ruleIssueText(issue)}
              </span>
            )}
          </For>
          <Show when={pending()}>
            <span class="approvals-row__hint">{t("settings.approvals.rules.removing")}</span>
          </Show>
        </span>
        <Show when={armedRule() !== key}>
          <IconButton
            ref={(element) => {
              removeButton = element;
            }}
            icon="x"
            size="sm"
            label={presentationOf(item).removeLabel}
            tone="danger-hover"
            disabled={props.busy || removingRule() !== null}
            onClick={() => {
              setBroad(null);
              setArmedRule(key);
            }}
          />
        </Show>
        <InlineConfirm
          armed={armedRule() === key}
          hiddenTrigger
          label={presentationOf(item).removeLabel}
          confirmLabel={t(
            item.kind === "single"
              ? "settings.approvals.rules.remove"
              : "settings.approvals.rules.removeFamily",
          )}
          hint={t(
            item.kind === "single"
              ? "settings.approvals.rules.removeHint"
              : "settings.approvals.rules.removeFamilyHint",
          )}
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

  const actionOptions = createMemo(() =>
    Object.entries(ACTION_KEYS).map(([value, key]) => ({ value, label: t(key) })),
  );
  const effectOptions = createMemo(() =>
    EFFECTS.map((entry) => ({ value: entry.value, label: t(entry.label) })),
  );
  const botOptions = () => {
    const options: { value: string; label: string; disabled?: boolean }[] = ownerBots().map(
      (bot) => ({ value: bot.id, label: bot.name }),
    );
    if (botId() !== "" && !options.some((option) => option.value === botId())) {
      options.push({
        value: botId(),
        label: t("settings.approvals.tools.botGoneOption"),
        disabled: true,
      });
    }
    return options;
  };
  const computerOptions = () => {
    const options: { value: string; label: string; disabled?: boolean }[] = targets().map(
      (computer) => ({
        value: computer.id,
        label: computerDisplayName(computer, props.computers),
      }),
    );
    if (computerId() !== "" && !options.some((option) => option.value === computerId())) {
      options.push({
        value: computerId(),
        label: t("settings.approvals.tools.computerGoneOption"),
        disabled: true,
      });
    }
    return options;
  };

  const botLabel = () => t("settings.approvals.tools.bot");
  const computerLabel = () => t("settings.approvals.tools.computer");
  const actionFieldLabel = () => t("settings.approvals.tools.action");
  const handlingLabel = () => t("settings.approvals.tools.handling");

  return (
    <div class="approvals-page approvals-tools">
      <Show when={props.rulesStatus === "error"}>
        <Banner
          tone="error"
          retryLabel={t("common.retry")}
          retryDisabled={props.busy}
          onRetry={() => void props.onRefreshRules()}
        >
          {t("settings.read.error")}
        </Banner>
      </Show>

      <Show when={displayItems().length > 0}>
        <section class="approvals-group" aria-labelledby="approvals-saved-title">
          <h3 class="approvals-group__title" id="approvals-saved-title">
            {t("settings.approvals.tools.saved")}
          </h3>
          <div class="approvals-box">
            <For each={displayItems()}>{(item) => ruleRow(item)}</For>
          </div>
          <Show when={ruleError()}>
            {(key) => (
              <p class="approvals-error" role="alert">
                {t(key())}
              </p>
            )}
          </Show>
        </section>
      </Show>

      <section class="approvals-group" aria-labelledby="approvals-add-title">
        <h3 class="approvals-group__title" id="approvals-add-title">
          {t("settings.approvals.tools.add")}
        </h3>
        <form class="approvals-tool-form" onSubmit={submit}>
          <div class="approvals-box">
            <div class="approvals-row approvals-form-row">
              <span class="approvals-row__label">{botLabel()}</span>
              <Show
                when={ownerBots().length > 0}
                fallback={
                  <span class="approvals-readonly">{t("settings.approvals.tools.noBot")}</span>
                }
              >
                <PermissionChoice
                  label={botLabel()}
                  name="rule_bot"
                  value={botValue()}
                  options={botOptions()}
                  disabled={savingState()}
                  onChange={(value) => {
                    const next = ownerBots().find((known) => known.id === value);
                    setBotId(value);
                    setComputerId(
                      next === undefined ? "" : (ruleTargets(next, props.computers)[0]?.id ?? ""),
                    );
                    setTouched(true);
                    setFormError(null);
                  }}
                  onOpenChange={(open) => choiceLayer("bot", open)}
                />
              </Show>
            </div>
            <Show when={!noComputer()}>
              <div class="approvals-row approvals-form-row">
                <span class="approvals-row__label">{computerLabel()}</span>
                <Show
                  when={targets().length > 0 || computerUnavailable()}
                  fallback={
                    <span class="approvals-readonly">
                      {t("settings.approvals.tools.noComputer")}
                    </span>
                  }
                >
                  <PermissionChoice
                    label={computerLabel()}
                    name="rule_computer"
                    value={computerValue()}
                    options={computerOptions()}
                    disabled={savingState() || targets().length === 0}
                    onChange={(value) => {
                      const bot = selectedBot();
                      if (botId() === "" && bot !== null) setBotId(bot.id);
                      setComputerId(value);
                      setTouched(true);
                      setFormError(null);
                    }}
                    onOpenChange={(open) => choiceLayer("computer", open)}
                  />
                </Show>
              </div>
              <div class="approvals-row approvals-form-row">
                <span class="approvals-row__label">{actionFieldLabel()}</span>
                <PermissionChoice
                  label={actionFieldLabel()}
                  name="rule_action"
                  value={action()}
                  options={actionOptions()}
                  disabled={savingState()}
                  onChange={(value) => {
                    markTouched();
                    setAction(value);
                    setFormError(null);
                  }}
                  onOpenChange={(open) => choiceLayer("action", open)}
                />
              </div>
              <label class="approvals-row approvals-form-row" for="approval-rule-prefix">
                <span class="approvals-row__label">{prefixLabel()}</span>
                <Input
                  id="approval-rule-prefix"
                  class="approvals-tool-input"
                  name="rule_prefix"
                  value={prefix()}
                  placeholder={
                    isShell()
                      ? t("settings.approvals.tools.commandPlaceholder", { command: "git status" })
                      : t("settings.approvals.tools.pathPlaceholder")
                  }
                  ariaLabel={prefixLabel()}
                  disabled={savingState()}
                  spellcheck={false}
                  autocapitalize="off"
                  onInput={(event) => {
                    markTouched();
                    setPrefixValue(event.currentTarget.value);
                    setFormError(null);
                  }}
                />
              </label>
              <div class="approvals-row approvals-form-row">
                <span class="approvals-row__label">{handlingLabel()}</span>
                <PermissionChoice
                  label={handlingLabel()}
                  name="rule_effect"
                  value={effect()}
                  options={effectOptions()}
                  disabled={savingState()}
                  onChange={(value) => {
                    markTouched();
                    setEffect(value as Rule["effect"]);
                    setFormError(null);
                  }}
                  onOpenChange={(open) => choiceLayer("effect", open)}
                />
              </div>
            </Show>
          </div>
          <Show when={botUnavailable()}>
            <p class="approvals-empty" role="alert">
              {t("settings.approvals.tools.botGone")}
            </p>
          </Show>
          <Show when={computerUnavailable()}>
            <p class="approvals-empty" role="alert">
              {t("settings.approvals.tools.computerGone")}
            </p>
          </Show>
          <Show when={noComputer()}>
            <p class="approvals-empty">{t("settings.approvals.tools.noComputer")}</p>
          </Show>
          <Show when={!noComputer()}>
            <div class="approvals-form-foot">
              <span
                class={`approvals-form-foot__note${note().error ? " is-error" : ""}`}
                aria-live="polite"
              >
                {note().text}
              </span>
              <Button type="submit" variant="primary" disabled={!canSave()} loading={saving()}>
                {saving()
                  ? t("settings.approvals.tools.saving")
                  : t("settings.approvals.tools.save")}
              </Button>
            </div>
            <Show when={formError()}>
              {(key) => (
                <p class="approvals-error" role="alert">
                  {t(key())}
                </p>
              )}
            </Show>
          </Show>
        </form>
      </section>

      <Show when={broad()}>
        {(rule) => (
          <ConfirmDialog
            title={t(broadTitle(rule().tool))}
            message={t("settings.approvals.tools.broadBody", {
              kind: t(
                rule().tool === "shell"
                  ? "settings.approvals.tools.broadKind.command"
                  : "settings.approvals.tools.broadKind.path",
              ),
              bot: botNameById(rule().bot),
              computer: computerNameById(rule().computer),
            })}
            confirmLabel={t("settings.approvals.tools.broadConfirm")}
            cancelLabel={t("common.cancel")}
            busy={saving()}
            onConfirm={() => {
              const candidate = draft();
              const same =
                candidate !== null &&
                candidate.bot === rule().bot &&
                candidate.computer === rule().computer &&
                candidate.effect === rule().effect &&
                candidate.tool === rule().tool &&
                candidate.prefix === rule().prefix;
              if (!same || !canSave()) {
                setBroad(null);
                setFormError(
                  duplicate()
                    ? "settings.approvals.tools.duplicate"
                    : botUnavailable()
                      ? "settings.approvals.tools.botGone"
                      : computerUnavailable()
                        ? "settings.approvals.tools.computerGone"
                        : "settings.approvals.tools.addError",
                );
                return;
              }
              setBroad(null);
              void save(candidate);
            }}
            onCancel={() => setBroad(null)}
          />
        )}
      </Show>
    </div>
  );
}
