import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type { Account, Bot, Computer, Rule, User } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { computerDisplayName, isCurrentComputer } from "@/shared/lib/computers";
import {
  type DisplayedRuleItem,
  groupRulesForDisplay,
  presentRuleItem,
  type RuleTargetIssue,
  ruleIssueOf,
  ruleTargets,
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
import type { ToolsFormState } from "./sectionState";

const ACTION_KEYS: Record<string, MessageKey> = {
  read_file: "settings.approvals.tools.action.read",
  write_file: "settings.approvals.tools.action.write",
  list_files: "settings.approvals.tools.action.list",
  shell: "settings.approvals.tools.action.shell",
};

const PREVIEW_ACTIONS: Record<string, string> = {
  read_file: "read",
  write_file: "write",
  list_files: "list",
  shell: "shell",
};

const EFFECTS = [
  { value: "ask", label: "settings.approvals.tools.effect.ask" },
  { value: "allow", label: "settings.approvals.tools.effect.allow" },
] as const;

export interface ToolsDraftState {
  dirty: boolean;
  saving: boolean;
  /** The open rule form itself has an unsaved edit. */
  ruleDirty?: boolean;
}

interface ToolsPermissionsProps {
  rules: Rule[];
  rulesStatus: SettingsReadStatus;
  bots: Bot[];
  computers: Computer[];
  users: User[];
  account: Account;
  busy: boolean;
  form: ToolsFormState;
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
  onOpenComputers?: () => void;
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

interface RuleGroup {
  botId: string | null;
  name: string | null;
  items: DisplayedRuleItem[];
}

interface FocusTarget {
  key: string | null;
  fallback: "add" | "back";
}

// The tool permissions page: the lasting per-Bot rules the Space stores, in
// the same display vocabulary as the Bot panel, then the one folded form that
// writes the four deterministic file and command rules. Creating an unprefixed
// Allow is a broad grant; it asks once more before it is written.
export default function ToolsPermissions(props: ToolsPermissionsProps) {
  const [saving, setSaving] = createSignal(false);
  const [formError, setFormError] = createSignal<MessageKey | null>(null);
  const [broad, setBroad] = createSignal<RuleDraft | null>(null);
  const [openChoice, setOpenChoice] = createSignal<string | null>(null);
  const [armedRule, setArmedRule] = createSignal<string | null>(null);
  const [removingRule, setRemovingRule] = createSignal<string | null>(null);
  const [ruleError, setRuleError] = createSignal<MessageKey | null>(null);
  const [discardRuleOpen, setDiscardRuleOpen] = createSignal(false);
  const [focusAfterRemove, setFocusAfterRemove] = createSignal<FocusTarget | null>(null);
  const removeButtons = new Map<string, HTMLButtonElement>();
  let addToggle: HTMLButtonElement | undefined;
  let prefixInput: HTMLInputElement | undefined;

  const formOpen = () => props.form.open();
  const botId = () => props.form.botId();
  const computerId = () => props.form.computerId();
  const action = () => props.form.action();
  const effect = () => props.form.effect();
  const commandPrefix = () => props.form.commandPrefix();
  const pathPrefix = () => props.form.pathPrefix();
  const touched = () => props.form.touched();

  const ownerBots = createMemo(() => props.bots.filter((bot) => bot.owner === props.account.id));
  const hasOwnerBot = () => ownerBots().length > 0;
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

  // The entry appears when this account owns a paired Local/SSH Computer, or
  // when any of its Bots already reaches one. A paired Computer that is not
  // yet granted to a Bot is still a real Computer, so it must not be covered
  // by the "pair a computer first" note.
  const hasAccountComputer = createMemo(() =>
    props.computers.some(
      (computer) =>
        computer.owner === props.account.id &&
        (computer.kind === "local" || computer.kind === "ssh") &&
        isCurrentComputer(computer),
    ),
  );
  const hasAnyTarget = createMemo(() =>
    ownerBots().some((bot) => ruleTargets(bot, props.computers).length > 0),
  );
  const canAdd = () => hasAccountComputer() || hasAnyTarget();

  const isShell = () => action() === "shell";
  const prefix = () => (isShell() ? commandPrefix() : pathPrefix());
  const setPrefixValue = (value: string) => {
    if (isShell()) props.form.setCommandPrefix(value);
    else props.form.setPathPrefix(value);
  };
  // The defaults are frozen the first time the form changes, so a Bot or a
  // Computer that later disappears cannot silently become another one.
  function lockSelection() {
    const bot = selectedBot();
    if (botId() === "" && bot !== null) props.form.setBotId(bot.id);
    const computer = selectedComputer();
    if (computerId() === "" && computer !== null) props.form.setComputerId(computer.id);
  }
  function markTouched() {
    lockSelection();
    props.form.setTouched(true);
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

  const preview = createMemo(() => {
    const bot = selectedBot();
    const computer = selectedComputer();
    if (bot === null || computer === null) return "";
    const value = prefix().trim();
    const actionKey = PREVIEW_ACTIONS[action()] ?? "shell";
    const key =
      `settings.approvals.tools.preview.${actionKey}.${value === "" ? "any" : "prefix"}.${effect()}` as MessageKey;
    return t(key, {
      bot: bot.name,
      computer: computerDisplayName(computer, props.computers),
      prefix: value,
    });
  });

  const dirty = () =>
    formOpen() && (touched() || commandPrefix().trim() !== "" || pathPrefix().trim() !== "");
  const savingState = () => props.busy || saving();
  const botUnavailable = () => botId() !== "" && selectedBot() === null;
  const computerUnavailable = () => computerId() !== "" && selectedComputer() === null;
  const canSave = () =>
    !savingState() && selectedBot() !== null && selectedComputer() !== null && !duplicate();

  function resetTransient() {
    setFormError(null);
    setBroad(null);
    setArmedRule(null);
    setRuleError(null);
    setOpenChoice(null);
    setDiscardRuleOpen(false);
  }

  createEffect(
    () => ({
      report: props.onState,
      state: {
        dirty: dirty(),
        saving: saving() || removingRule() !== null,
        ruleDirty: dirty(),
      },
    }),
    ({ report, state }) => {
      report(state);
    },
  );

  createEffect(
    () => ({
      open: broad() !== null || armedRule() !== null || openChoice() !== null || discardRuleOpen(),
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
      resetTransient();
      props.form.reset();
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

  function focusAddToggle() {
    queueMicrotask(() => {
      if (addToggle?.isConnected) addToggle.focus({ preventScroll: true });
    });
  }

  function openForm() {
    setFormError(null);
    props.form.setOpen(true);
    queueMicrotask(() => {
      document.getElementById("permission-choice-rule_bot")?.focus({ preventScroll: true });
    });
  }

  function closeForm() {
    props.form.reset();
    setFormError(null);
    focusAddToggle();
  }

  function toggleForm() {
    if (!formOpen()) {
      openForm();
      return;
    }
    if (dirty()) {
      setDiscardRuleOpen(true);
      return;
    }
    closeForm();
  }

  function cancelDiscardRule() {
    setDiscardRuleOpen(false);
    queueMicrotask(() => {
      if (prefixInput?.isConnected) prefixInput.focus({ preventScroll: true });
      else document.getElementById("permission-choice-rule_bot")?.focus({ preventScroll: true });
    });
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
      resetTransient();
      props.form.reset();
      focusAddToggle();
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
        return t("settings.approvals.rules.unpaired");
      case "revoked":
        return t("settings.approvals.rules.revoked");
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

  const groups = createMemo<RuleGroup[]>(() => {
    const items = displayItems();
    if (items.length === 0) return [];
    const byBot = new Map<string, { botId: string; name: string; items: DisplayedRuleItem[] }>();
    for (const item of items) {
      const botId = item.rule.bot;
      const name = botOf(item.rule)?.name ?? botId;
      const known = byBot.get(botId);
      if (known) known.items.push(item);
      else byBot.set(botId, { botId, name, items: [item] });
    }
    if (byBot.size < 2) return [{ botId: null, name: null, items }];
    return [...byBot.values()]
      .sort(
        (left, right) =>
          left.name.localeCompare(right.name) || left.botId.localeCompare(right.botId),
      )
      .map((group) => ({ botId: group.botId, name: group.name, items: group.items }));
  });
  const grouped = () => groups().length > 1;
  const orderedItems = () => groups().flatMap((group) => group.items);

  function scopeLine(item: DisplayedRuleItem): string | null {
    const scope = presentationOf(item).scope;
    if (grouped()) return scope?.label ?? null;
    const botName = botNameOf(item.rule);
    return scope === null ? botName : `${botName} · ${scope.label}`;
  }

  function issuesOf(item: DisplayedRuleItem): RuleTargetIssue[] {
    const found: RuleTargetIssue[] = [];
    for (const rule of item.rules) {
      const issue = ruleIssueOf(botOf(rule), rule, props.computers);
      if (issue !== null && !found.includes(issue)) found.push(issue);
    }
    return found;
  }

  async function removeItem(item: DisplayedRuleItem) {
    if (props.busy || removingRule() !== null) return;
    setRuleError(null);
    const items = orderedItems();
    const index = items.findIndex((known) => itemKey(known) === itemKey(item));
    const next = items[index + 1] ?? items[index - 1] ?? null;
    setFocusAfterRemove({
      key: next === null ? null : itemKey(next),
      fallback: canAdd() ? "add" : "back",
    });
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

  function focusFallback(): HTMLElement | null {
    const target = focusAfterRemove();
    if (target?.key) {
      const next = removeButtons.get(target.key);
      if (next?.isConnected) return next;
    }
    if (canAdd() && addToggle?.isConnected) return addToggle;
    return (
      document.querySelector<HTMLElement>(".settings__back") ??
      document.querySelector<HTMLElement>(".dialog__close")
    );
  }

  function ruleRow(item: DisplayedRuleItem) {
    const key = itemKey(item);
    const pending = () => removingRule() === key;
    const armed = () => armedRule() === key;
    const text = () => presentationOf(item);
    return (
      <div
        class={`approvals-rule-row${armed() ? " approvals-rule-row--armed" : ""}`}
        aria-busy={pending() ? "true" : undefined}
      >
        <span class="approvals-rule-row__copy">
          <span class="approvals-row__label">
            {t(`settings.approvals.tools.effect.${item.rule.effect}`)} · {text().title}
            <Show when={text().prefix}>
              {(value) => <code class="approvals-rule-row__prefix">{value()}</code>}
            </Show>
          </span>
          <Show when={scopeLine(item)}>
            {(line) => <span class="approvals-rule-row__scope">{line()}</span>}
          </Show>
          <For each={issuesOf(item)}>
            {(issue) => (
              <span class="approvals-row__hint approvals-rule-row__issue">
                <Icon name="alert" size="sm" />
                {ruleIssueText(issue)}
              </span>
            )}
          </For>
          <Show when={text().author}>
            {(author) => (
              <span class="approvals-row__hint">
                {t("settings.approvals.rules.author", { name: author() })}
              </span>
            )}
          </Show>
          <Show when={pending()}>
            <span class="approvals-row__hint">{t("settings.approvals.rules.removing")}</span>
          </Show>
        </span>
        <Show when={!armed()}>
          <IconButton
            ref={(element) => {
              removeButtons.set(key, element);
            }}
            icon="x"
            size="sm"
            label={text().removeLabel}
            tone="danger-hover"
            disabled={props.busy || removingRule() !== null}
            onClick={() => {
              setBroad(null);
              setOpenChoice(null);
              setRuleError(null);
              setFocusAfterRemove({ key, fallback: canAdd() ? "add" : "back" });
              setArmedRule(key);
            }}
          />
        </Show>
        <InlineConfirm
          armed={armed()}
          hiddenTrigger
          label={text().removeLabel}
          confirmLabel={t("settings.approvals.rules.remove")}
          hint={t("settings.approvals.rules.removeHint", { bot: botNameOf(item.rule) })}
          disabled={props.busy || pending()}
          working={pending()}
          fallback={focusFallback}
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

      <Show when={props.rulesStatus === "ready" && displayItems().length === 0}>
        <p class="approvals-empty">{t("settings.approvals.tools.empty")}</p>
      </Show>

      <Show when={displayItems().length > 0}>
        <For each={groups()}>
          {(group) => (
            <section
              class="approvals-group"
              aria-label={group.name === null ? t("settings.approvals.tools.row") : undefined}
              aria-labelledby={
                group.name === null ? undefined : `approvals-bot-title-${group.botId}`
              }
            >
              <Show when={group.name}>
                {(name) => (
                  <h2 class="approvals-bot-title" id={`approvals-bot-title-${group.botId}`}>
                    {name()}
                  </h2>
                )}
              </Show>
              <div class="approvals-box">
                <For each={group.items}>{(item) => ruleRow(item)}</For>
              </div>
            </section>
          )}
        </For>
      </Show>

      <Show when={ruleError()}>
        {(key) => (
          <p class="approvals-error" role="alert">
            {t(key())}
          </p>
        )}
      </Show>

      <Show
        when={canAdd()}
        fallback={<p class="approvals-group__note">{t("settings.approvals.tools.noTargets")}</p>}
      >
        <section class="approvals-group" aria-label={t("settings.approvals.tools.add")}>
          <Show when={!formOpen()}>
            <div class="approvals-box">
              <button
                ref={(element) => {
                  addToggle = element;
                }}
                type="button"
                class="approvals-add approvals-add--rule"
                aria-expanded="false"
                onClick={toggleForm}
              >
                <Icon name="plus" size="sm" />
                {t("settings.approvals.tools.add")}
              </button>
            </div>
          </Show>
          <Show when={formOpen()}>
            <button
              ref={(element) => {
                addToggle = element;
              }}
              type="button"
              class="approvals-add approvals-add--rule"
              aria-expanded="true"
              aria-controls="rule-editor"
              aria-label={`${t("settings.approvals.tools.add")} · ${t(
                "settings.approvals.tools.collapse",
              )}`}
              onClick={toggleForm}
            >
              {t("settings.approvals.tools.add")}
              <Icon name="chevron-up" size="sm" />
            </button>
            <form class="approvals-tool-form" id="rule-editor" onSubmit={submit}>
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
                        props.form.setBotId(value);
                        props.form.setComputerId(
                          next === undefined
                            ? ""
                            : (ruleTargets(next, props.computers)[0]?.id ?? ""),
                        );
                        props.form.setTouched(true);
                        setFormError(null);
                      }}
                      onOpenChange={(open) => choiceLayer("bot", open)}
                    />
                  </Show>
                </div>
                <Show when={hasOwnerBot() && !noComputer()}>
                  <div class="approvals-row approvals-form-row">
                    <span class="approvals-row__label">{computerLabel()}</span>
                    <Show
                      when={targets().length > 0 || computerUnavailable()}
                      fallback={
                        <span class="approvals-readonly">
                          {t("settings.approvals.tools.noBot")}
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
                          if (botId() === "" && bot !== null) props.form.setBotId(bot.id);
                          props.form.setComputerId(value);
                          props.form.setTouched(true);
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
                        props.form.setAction(value);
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
                          ? t("settings.approvals.tools.commandPlaceholder", {
                              command: "git status",
                            })
                          : t("settings.approvals.tools.pathPlaceholder")
                      }
                      ariaLabel={prefixLabel()}
                      disabled={savingState()}
                      spellcheck={false}
                      autocapitalize="off"
                      ref={(element) => {
                        prefixInput = element;
                      }}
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
                        props.form.setEffect(value as Rule["effect"]);
                        setFormError(null);
                      }}
                      onOpenChange={(open) => choiceLayer("effect", open)}
                    />
                  </div>
                </Show>
              </div>
              <Show when={hasOwnerBot() && noComputer()}>
                <div class="approvals-hosted">
                  <span>{t("settings.approvals.tools.hostedOnly")}</span>
                  <Button
                    variant="soft"
                    class="approvals-hosted__button"
                    disabled={savingState()}
                    onClick={() => props.onOpenComputers?.()}
                  >
                    {t("settings.approvals.tools.openComputers")}
                  </Button>
                </div>
              </Show>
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
              <Show when={hasOwnerBot() && !noComputer()}>
                <div class="approvals-form-foot">
                  <span
                    class={`approvals-form-foot__note${duplicate() ? " is-error" : ""}`}
                    role="status"
                    aria-live="polite"
                    aria-atomic="true"
                  >
                    {duplicate() ? t("settings.approvals.tools.duplicate") : preview()}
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
          </Show>
        </section>
      </Show>

      <Show when={discardRuleOpen()}>
        <ConfirmDialog
          title={t("settings.approvals.tools.discardTitle")}
          message={t("settings.approvals.unsaved.message")}
          cancelLabel={t("settings.approvals.unsaved.stay")}
          confirmLabel={t("settings.approvals.unsaved.discard")}
          closeLabel={t("settings.approvals.unsaved.stay")}
          tone="danger"
          onCancel={cancelDiscardRule}
          onConfirm={() => {
            setDiscardRuleOpen(false);
            closeForm();
          }}
        />
      </Show>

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
