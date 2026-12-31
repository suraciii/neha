import { type Accessor, createSignal, For, Show } from "solid-js";
import type {
  BoardView,
  Bot,
  Computer,
  MemoryEntry,
  MemoryKind,
  MemoryList,
  MemoryScope,
  Rule,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  type DisplayedRuleItem,
  groupRulesForDisplay,
  presentRuleItem,
  type RuleTargetIssue,
  ruleTargetIssue,
} from "@/shared/lib/tools";
import Button from "@/shared/ui/Button";
import { Field, Textarea } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import type { MemorySave } from "../../model/botPage";
import { isComputerTool } from "../../model/computer";
import "./RulesTab.css";

interface RulesTabProps {
  // BotPanel's Show callback: the Bot whose owner and memory authors are named.
  bot: Accessor<Bot>;
  // BotPanel.computers: the Computers this owner may name, so a rule for one of
  // them reads its name and the add form can offer it.
  computers: Accessor<Computer[]>;
  // The Boards the reader can see, so a Board-scoped entry names its Board.
  boards: Accessor<BoardView[]>;
  // BotPanel.isOwner: only the owner reads, adds, and removes rules.
  isOwner: Accessor<boolean>;
  // BotPanel.rules: the approval rules the Space holds for this Bot.
  rules: Accessor<Rule[]>;
  // BotPanel.memories: the entries and capacity the Space answers with.
  memories: Accessor<MemoryList>;
  // BotPanel.busy: a write is on its way to the Space.
  busy: Accessor<boolean>;
  // BotPanelProps.onRulesRemove: removes one rule or one consent family by id.
  onRulesRemove: (rules: string[]) => unknown;
  // BotPanelProps.onMemoryRemove: removes one memory entry by id.
  onMemoryRemove: (memory: string) => void | Promise<void>;
  // BotPanelProps.onMemorySave: adds one entry, or replaces one with new text,
  // and answers whether the Space accepted it.
  onMemorySave: (write: MemorySave) => Promise<boolean>;
  // Which part of the page this mount owns: the approval rules, the memory
  // entries, or both. The settings home opens each on its own page, so one
  // component keeps the two halves' behavior in one place; the default keeps
  // the combined page every other caller reads.
  parts?: "all" | "rules" | "memory";
  // A sentence under the Memory heading, so the Memory page can say what the
  // entries are for without a second component.
  memoryNote?: string;
  // Opens Settings → Approvals, where rules are created and edited.
  onOpenApprovals?: () => void;
}

// The kinds of memory entry, in the order the panel groups them: the lasting
// rules first, then the notes the Bot keeps for itself.
const KINDS: MemoryKind[] = ["rule", "note"];

// The scopes a memory entry applies in, in the order the panel groups them: the
// owner's Chats, one User's Chat, the Group where it was learned, and the Board
// a Task ran in.
const SCOPES: MemoryScope[] = ["owner", "user", "group", "board"];

export default function RulesTab(props: RulesTabProps) {
  // The entry being added: its kind, and the text on its way to the Space. The
  // text clears only when the Space accepts it, so a refusal keeps the draft.
  const [addKind, setAddKind] = createSignal<MemoryKind>("rule");
  const [addText, setAddText] = createSignal("");
  // The entry being edited and the draft that replaces its text. The panel
  // edits one entry at a time; opening another drops the first draft.
  const [editing, setEditing] = createSignal<string | null>(null);
  const [editText, setEditText] = createSignal("");
  // The rule item whose removal is on its way, so a second click waits.
  const [removing, setRemoving] = createSignal<string | null>(null);
  // The rule item whose inline removal confirmation is open. One row at a
  // time, just like the Approvals page.
  const [armedRule, setArmedRule] = createSignal<string | null>(null);
  const [focusAfterRemove, setFocusAfterRemove] = createSignal<string | null>(null);
  const removeButtons = new Map<string, HTMLButtonElement>();
  let manageButton: HTMLButtonElement | undefined;
  // Why a recorded rule cannot act now. It stays in the list: the Space keeps
  // the rule, and a restored authorization makes it effective again.
  function ruleIssue(rule: Rule): RuleTargetIssue | null {
    // Only a Computer action's rule matches through a Computer. A server's
    // tool, a Skill call, and a management action are answered by the Space,
    // so a Computer recorded beside them says nothing about whether the rule
    // still applies.
    if (!isComputerTool(rule.tool, rule.server)) return null;
    return ruleTargetIssue(props.bot(), rule.computer ?? rule.app_computer, props.computers());
  }
  function issueText(issue: RuleTargetIssue): string {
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
  // The scope the add form writes: the owner writes an owner entry, and another
  // User writes the entry for their Chat with the Bot. The form offers no Group
  // scope; the Bot's tools and the CLI write Group entries.
  const addScope = (): MemoryScope => (props.isOwner() ? "owner" : "user");

  // Adds the drafted entry. The Space trims it too; this refuses one that would
  // hold nothing, and sends no write while another is on its way.
  async function addMemory() {
    const text = addText().trim();
    if (text === "" || props.busy()) return;
    const saved = await props.onMemorySave({
      kind: addKind(),
      scope: addScope(),
      scope_id: null,
      text,
      replaces: undefined,
    });
    if (saved) setAddText("");
  }

  // Opens one entry's editor with its text, so a Save changes only what the
  // User typed rather than starting from nothing.
  function startEdit(entry: MemoryEntry) {
    setEditing(entry.memory);
    setEditText(entry.text ?? "");
  }

  // Saves the edited text as a replacement of the entry it came from, keeping
  // the entry's kind and scope. A refused save keeps the draft and its error.
  async function saveEdit(entry: MemoryEntry) {
    const text = editText().trim();
    if (text === "" || props.busy()) return;
    const saved = await props.onMemorySave({
      kind: entry.kind,
      scope: entry.scope,
      scope_id: entry.scope_id,
      text,
      replaces: entry.memory,
    });
    if (saved) setEditing(null);
  }

  // The rules grouped into the same display items the Approvals pane uses: a
  // first-use consent is one screen or app family and removes as one batch.
  const displayedRules = () => {
    const bot = props.bot();
    return groupRulesForDisplay(props.rules(), bot ? [bot] : []);
  };
  const itemKey = (item: DisplayedRuleItem) => item.ruleIds.join("|");
  const presentationOf = (item: DisplayedRuleItem) =>
    presentRuleItem(item, { bots: [props.bot()], computers: props.computers() });

  // A family shows every distinct problem any of its rules has; the record
  // keeps them all, and restoring the authorization makes them act again.
  function issuesOf(item: DisplayedRuleItem): RuleTargetIssue[] {
    const issues: RuleTargetIssue[] = [];
    for (const rule of item.rules) {
      const issue = ruleIssue(rule);
      if (issue !== null && !issues.includes(issue)) issues.push(issue);
    }
    return issues;
  }

  async function removeItem(item: DisplayedRuleItem) {
    if (props.busy() || removing() !== null) return;
    const key = itemKey(item);
    const items = displayedRules();
    const index = items.findIndex((known) => itemKey(known) === key);
    const next = items[index + 1] ?? items[index - 1] ?? null;
    setRemoving(key);
    let removed = false;
    try {
      removed = (await props.onRulesRemove(item.ruleIds)) !== false;
    } catch {
      // The Bot page reports a refused removal; the list stays as it was.
      removed = false;
    } finally {
      setRemoving(null);
    }
    setFocusAfterRemove(removed ? (next === null ? null : itemKey(next)) : key);
    setArmedRule(null);
  }

  function focusFallback(): HTMLElement | null {
    const next = focusAfterRemove();
    if (next !== null) {
      const button = removeButtons.get(next);
      if (button?.isConnected) return button;
    }
    return manageButton ?? null;
  }

  function ruleRow(item: DisplayedRuleItem) {
    const rule = item.rule;
    const key = itemKey(item);
    const pending = () => removing() === key;
    const armed = () => armedRule() === key;
    const text = () => presentationOf(item);
    return (
      <div
        class={`row rules-row${armed() ? " rules-row--armed" : ""}`}
        aria-busy={pending() ? "true" : undefined}
      >
        <span class="row__text">
          <span class={rule.server ? "row__name mono" : "row__name"}>
            {t(`settings.approvals.tools.effect.${rule.effect}`)} · {text().title}
            <Show when={text().prefix}>
              {(prefix) => <code class="approvals-rule-row__prefix">{prefix()}</code>}
            </Show>
          </span>
          <Show when={text().scope}>
            {(scope) => <span class="approvals-rule-row__scope">{scope().label}</span>}
          </Show>
          <For each={issuesOf(item)}>
            {(issue) => (
              <span class="row__meta row__warning">
                <Icon name="alert" size="sm" />
                {issueText(issue)}
              </span>
            )}
          </For>
        </span>
        <Show when={!armed()}>
          <IconButton
            ref={(element) => {
              removeButtons.set(key, element);
            }}
            icon="x"
            tone="danger-hover"
            label={text().removeLabel}
            disabled={props.busy() || removing() !== null}
            onClick={() => {
              setFocusAfterRemove(key);
              setArmedRule(key);
            }}
          />
        </Show>
        <InlineConfirm
          armed={armed()}
          hiddenTrigger
          label={text().removeLabel}
          confirmLabel={t("settings.approvals.rules.remove")}
          hint={text().removeHint}
          disabled={props.busy() || pending()}
          working={pending()}
          fallback={focusFallback}
          onArm={() => setArmedRule(key)}
          onCancel={() => setArmedRule(null)}
          onConfirm={() => removeItem(item)}
        />
      </div>
    );
  }

  // The entries of one kind and scope, grouped by the Chat or Group they
  // apply in: each scope_id has its own budget.
  const scopedOf = (kind: MemoryKind, scope: MemoryScope) =>
    props.memories().entries.filter((entry) => entry.kind === kind && entry.scope === scope);
  const scopeGroupsOf = (kind: MemoryKind, scope: MemoryScope) => {
    const groups = new Map<string, MemoryEntry[]>();
    for (const entry of scopedOf(kind, scope)) {
      const key = entry.scope_id ?? "none";
      groups.set(key, [...(groups.get(key) ?? []), entry]);
    }
    return [...groups.entries()].map(([id, entries]) => ({ id, entries }));
  };
  const groupUsedOf = (entries: MemoryEntry[]) =>
    entries.reduce((used, entry) => used + entry.size, 0);
  const limitOf = (kind: MemoryKind) => props.memories().limits[kind] ?? 0;
  // Each scope has its own budget. The panel stays quiet until a scope has
  // spent four fifths of it, then offers one gentle tidy-up cue.
  const nearFullOf = (kind: MemoryKind, entries: MemoryEntry[]) => {
    const limit = limitOf(kind);
    return limit > 0 && groupUsedOf(entries) * 5 >= limit * 4;
  };
  const scopeTitle = (kind: MemoryKind, scope: MemoryScope, id: string) => {
    const name = t(`bot.memory.scope.${scope}`);
    if (id === "none") return `${t(`bot.memory.${kind}s`)} · ${name}`;
    // A Board-scoped entry names the Board the reader can open, so the panel
    // never shows a bare identifier where a name exists.
    const board = scope === "board" ? props.boards().find((known) => known.board === id) : null;
    if (board) return `${t(`bot.memory.${kind}s`)} · ${name} (${board.name})`;
    return `${t(`bot.memory.${kind}s`)} · ${name} (${id.slice(0, 8)})`;
  };

  // Who wrote one entry: the Bot for a note, and the owner or another User
  // whose words gave a rule.
  function authorOf(entry: MemoryEntry): string {
    if (entry.author_bot) return t("bot.memory.author.bot");
    if (entry.author === props.bot().owner) return t("bot.memory.author.owner");
    return t("bot.memory.author.user");
  }

  // What wrote one entry: the Message, run, or command the record names.
  function sourceOf(entry: MemoryEntry): string {
    return t(`bot.memory.source.${entry.source_kind}`, { source: entry.source });
  }

  return (
    <>
      {/* The rules are the owner's: a User the Bot is shared with
          sees no rules and adds none. Their memory entries stay
          theirs, and the section below lists only those. */}
      <Show when={props.isOwner() && (props.parts ?? "all") !== "memory"}>
        <section class="bot-section" aria-label={t("bot.section.rules")}>
          <h2 class="bot-section__title">{t("bot.section.rules")}</h2>
          <Show
            when={props.rules().length > 0}
            fallback={<p class="rows__empty">{t("bot.rules.empty")}</p>}
          >
            <div class="rows">
              <For each={displayedRules()}>{(item) => ruleRow(item)}</For>
            </div>
          </Show>
          <div class="bot-section__foot">
            <Button
              ref={(element) => {
                manageButton = element;
              }}
              variant="soft"
              size="sm"
              class="rules-manage"
              onClick={() => props.onOpenApprovals?.()}
            >
              {t("bot.rules.manage")}
            </Button>
          </div>
        </section>
      </Show>

      <Show when={(props.parts ?? "all") !== "rules"}>
        <section class="bot-section" aria-label={t("bot.section.memory")}>
          <h2 class="bot-section__title">{t("bot.section.memory")}</h2>
          <Show when={props.memoryNote}>{(note) => <p class="bot-section__note">{note()}</p>}</Show>
          {/* An empty memory still shows how much each kind may hold, so
            the panel names the room before the Bot keeps anything. */}
          <Show when={props.memories().entries.length === 0}>
            <p class="rows__empty">{t("bot.memory.empty")}</p>
          </Show>
          <div class="memory">
            <For each={KINDS}>
              {(kind) => (
                <div class="memory__group">
                  <div class="memory__head">
                    <h3 class="memory__kind">{t(`bot.memory.${kind}s`)}</h3>
                  </div>
                  {/* One group per scope the kind holds entries in;
                    a scope with none stays off the panel. */}
                  <For each={SCOPES}>
                    {(scope) => (
                      <For each={scopeGroupsOf(kind, scope)}>
                        {(group) => (
                          <div class="memory__scope">
                            <div class="memory__head">
                              <h4 class="memory__scope-title">
                                {scopeTitle(kind, scope, group.id)}
                              </h4>
                            </div>
                            <div class="rows">
                              <For each={group.entries}>
                                {(entry) => (
                                  <div class="row">
                                    <span class="chip">{t(`bot.memory.scope.${entry.scope}`)}</span>
                                    <span class="row__text">
                                      {/* A User who does not read an entry
                                      sees its metadata only, the way
                                      the Space answers it. */}
                                      <Show when={entry.readable}>
                                        <span class="row__name memory__text">{entry.text}</span>
                                      </Show>
                                      <span class="row__meta">
                                        {`${authorOf(entry)} · ${sourceOf(entry)}`}
                                      </span>
                                    </span>
                                    <Show when={entry.removable}>
                                      <div class="row__actions">
                                        {/* Only an entry the User reads has text to
                                        start from, so only that one edits. All
                                        its metadata stays clear either way. */}
                                        <Show when={entry.readable}>
                                          <IconButton
                                            icon="edit"
                                            label={t("bot.memory.edit")}
                                            ariaExpanded={editing() === entry.memory}
                                            disabled={props.busy()}
                                            onClick={() => startEdit(entry)}
                                          />
                                        </Show>
                                        <IconButton
                                          icon="x"
                                          tone="danger-hover"
                                          label={t("bot.memory.remove")}
                                          disabled={props.busy()}
                                          onClick={() => void props.onMemoryRemove(entry.memory)}
                                        />
                                      </div>
                                    </Show>
                                    <Show when={editing() === entry.memory}>
                                      <form
                                        class="row__editor"
                                        onSubmit={(event) => {
                                          event.preventDefault();
                                          void saveEdit(entry);
                                        }}
                                      >
                                        <Field label={t("bot.memory.text")}>
                                          <Textarea
                                            name="memory_edit_text"
                                            rows={3}
                                            value={editText()}
                                            disabled={props.busy()}
                                            onInput={(event) =>
                                              setEditText(event.currentTarget.value)
                                            }
                                          />
                                        </Field>
                                        <div class="row__actions">
                                          <Button
                                            disabled={props.busy()}
                                            onClick={() => setEditing(null)}
                                          >
                                            {t("bot.memory.cancel")}
                                          </Button>
                                          <Button
                                            variant="primary"
                                            type="submit"
                                            disabled={props.busy() || editText().trim() === ""}
                                          >
                                            {t("bot.memory.save")}
                                          </Button>
                                        </div>
                                      </form>
                                    </Show>
                                  </div>
                                )}
                              </For>
                            </div>
                            <Show when={nearFullOf(kind, group.entries)}>
                              <p class="field__hint memory__near-full" data-memory-near-full>
                                {t("bot.memory.nearFull")}
                              </p>
                            </Show>
                          </div>
                        )}
                      </For>
                    )}
                  </For>
                </div>
              )}
            </For>
          </div>
          {/* The form adds an entry where the User writes it: the owner writes an
            owner entry, another User writes the entry for their Chat. Its kind
            is the User's choice; the scope follows the reader, and the form
            offers no Group scope, which only the Bot's tools write. */}
          <form
            class="bot-form"
            onSubmit={(event) => {
              event.preventDefault();
              void addMemory();
            }}
          >
            <div class="field-row">
              <Field label={t("bot.memory.kind")}>
                <SegmentedControl<MemoryKind>
                  label={t("bot.memory.kind")}
                  value={addKind()}
                  items={KINDS.map((kind) => ({
                    value: kind,
                    label: t(`bot.memory.${kind}s`),
                  }))}
                  onChange={setAddKind}
                />
              </Field>
            </div>
            <Field label={t("bot.memory.text")}>
              <Textarea
                name="memory_text"
                rows={3}
                placeholder={t("bot.memory.placeholder")}
                value={addText()}
                disabled={props.busy()}
                onInput={(event) => setAddText(event.currentTarget.value)}
              />
            </Field>
            <div class="bot-section__foot">
              <Button
                variant="primary"
                type="submit"
                disabled={props.busy() || addText().trim() === ""}
              >
                {t("bot.memory.add")}
              </Button>
            </div>
            <span class="field__hint">{t("bot.memory.add.hint")}</span>
          </form>
        </section>
      </Show>
    </>
  );
}
