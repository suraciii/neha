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
import { formatBytes } from "@/shared/api";
import { t } from "@/shared/i18n";
import { computerDisplayName } from "@/shared/lib/computerIdentity";
import { toolDisplayName } from "@/shared/lib/toolNames";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import { Field, Input, Select } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import type { MemorySave } from "../../model/botPage";
import {
  type Draft,
  type RuleTargetIssue,
  type RuleTargetState,
  ruleTargetIssue,
  ruleTargets,
} from "../../model/botPanel";
import { isComputerTool } from "../../model/computer";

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
  // BotPanel.hosted: a Hosted Computer takes no Local action rules. A Local or
  // SSH Computer runs those tools itself, so it keeps the add form.
  hosted: Accessor<boolean>;
  // BotPanel.busy: a write is on its way to the Space.
  busy: Accessor<boolean>;
  // BotPanel draft().effect: the effect of the rule being added.
  effect: Accessor<Rule["effect"]>;
  // BotPanel draft().tool: the tool of the rule being added.
  tool: Accessor<string>;
  // BotPanel draft().command: the command prefix of the rule being added.
  command: Accessor<string>;
  // BotPanel draft().path: the path prefix of the rule being added.
  path: Accessor<string>;
  // BotPanel draft().ruleComputer: the concrete Computer the rule covers.
  ruleComputer: Accessor<string>;
  // BotPanel draft().ruleComputerStale: the target needs an explicit choice.
  ruleComputerStale: Accessor<boolean>;
  // BotPanel ruleTargetReadiness: whether the bound target can take a rule.
  ruleTargetState: Accessor<RuleTargetState>;
  // BotPanel.chooseRuleTarget: binds the Computer the owner just picked.
  chooseRuleTarget: (computer: string) => void;
  // BotPanel.patch: updates the one draft owned by the panel.
  patch: (write: Partial<Draft>) => void;
  // BotPanel.addRule: validates and sends the drafted rule, which always names
  // the Computer it covers.
  addRule: () => void | Promise<void>;
  // BotPanelProps.onRuleRemove: removes one rule by id.
  onRuleRemove: (rule: string) => void | Promise<void>;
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
}

// The tools every Bot has. A rule names one of these, so the panel offers the
// set the execution side runs rather than a name it would refuse.
const TOOLS = ["shell", "read_file", "write_file", "list_files"];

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
  // The Computers the draft may name. The Home comes first, then the grants
  // that still name a paired Computer.
  const targetComputers = () => ruleTargets(props.bot(), props.computers());
  // The name the owner reads for one Computer, with a suffix only when another
  // Computer carries the same name.
  const computerName = (known: Computer) => computerDisplayName(known, props.computers());
  const targetOptionLabel = (known: Computer) =>
    known.id === props.bot().computer
      ? t("botGrants.rules.home", { computer: computerName(known) })
      : computerName(known);
  // The Computer the draft bound, named even when its row left the list: the
  // warning has to say which machine lost access.
  const draftedComputerName = () => {
    const known = props.computers().find((computer) => computer.id === props.ruleComputer());
    return known ? computerName(known) : t("botGrants.rules.saved.goneComputer");
  };
  // Why a stale draft needs another choice. An available Computer after a lost
  // grant or a Home move still needs the owner's confirmation.
  function targetNotice(): string {
    const issue = ruleTargetIssue(props.bot(), props.ruleComputer(), props.computers());
    const computer = draftedComputerName();
    if (issue !== null && issue !== "ssh-unbound") {
      return t(`botGrants.rules.target.${issue}`, { computer });
    }
    return t("botGrants.rules.target.confirm", { computer });
  }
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
        return t("botGrants.rules.saved.unpaired");
      case "revoked":
        return t("botGrants.rules.saved.revoked");
      case "ssh-unbound":
        return t("botGrants.rules.saved.sshUnbound");
    }
  }
  // The Computer a rule covers when it is not the Home Computer, in the owner's
  // words. A rule that names no Computer, or names the Home, covers the Home.
  function ruleComputerName(rule: Rule): string | null {
    // The same match the warning uses: only a Computer action's rule carries a
    // Computer scope. An auto-saved MCP rule records the server id in its
    // `computer` field, which names no Computer at all.
    if (!isComputerTool(rule.tool, rule.server)) return null;
    const covered = rule.computer ?? rule.app_computer;
    if (covered === undefined || covered === null) return null;
    if (covered === props.bot().computer) return null;
    // An empty list is a read still on its way: it does not prove removal.
    if (props.computers().length === 0) return null;
    const known = props.computers().find((computer) => computer.id === covered);
    return known ? computerName(known) : t("botGrants.rules.saved.goneComputer");
  }
  const ruleName = (rule: Rule): string => {
    const tool = toolDisplayName(rule.tool, rule.server != null);
    const computer = ruleComputerName(rule);
    return computer === null ? tool : `${computer} · ${tool}`;
  };
  const ruleReady = () =>
    props.ruleTargetState() === "ready" && !props.ruleComputerStale() && props.tool() !== "";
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

  // The name behind the identifier a rule stores: the Space's read adds it,
  // and a rule whose skill or server left its library falls back to the
  // identifier rather than showing a name the panel made up.
  function skillName(rule: Rule): string {
    return rule.skill_name ?? rule.skill ?? "";
  }

  // What one rule covers, in the record's words. A rule that names a call the
  // Space answers says which skill or server it covers, so two rules for the
  // same tool are told apart.
  function scope(rule: Rule): string {
    const parts: string[] = [];
    if (rule.skill) parts.push(t("bot.rules.scope.skill", { skill: skillName(rule) }));
    if (rule.script) parts.push(t("bot.rules.scope.script", { script: rule.script }));
    if (rule.server) {
      parts.push(
        t("bot.rules.scope.server", {
          server: rule.server_name ?? rule.server,
          tool: toolDisplayName(rule.tool, true),
        }),
      );
    }
    if (rule.command_prefix) parts.push(t("approval.scope.shell", { prefix: rule.command_prefix }));
    if (rule.path_prefix) parts.push(t("approval.scope.files", { path: rule.path_prefix }));
    return parts.length === 0
      ? t("bot.rules.scope.all", { tool: toolDisplayName(rule.tool, rule.server != null) })
      : parts.join(" · ");
  }

  // What a rule's Remove control names. A rule that covers one skill's script
  // or one server's tool says which one, so its control is not one of two
  // alike.
  function removeLabel(rule: Rule): string {
    if (rule.skill) {
      return rule.script === undefined || rule.script === null
        ? t("bot.rules.remove", { tool: skillName(rule) })
        : t("bot.rules.remove.skill", { skill: skillName(rule), script: rule.script });
    }
    if (rule.server) {
      return t("bot.rules.remove.server", {
        server: rule.server_name ?? rule.server,
        tool: toolDisplayName(rule.tool, true),
      });
    }
    // A command or path rule is named by what it covers, not only by its tool:
    // two shell rules for different commands are two different rules.
    if (rule.command_prefix || rule.path_prefix)
      return t("bot.rules.remove", { tool: scope(rule) });
    return t("bot.rules.remove", { tool: toolDisplayName(rule.tool, rule.server != null) });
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
  const usedOf = (kind: MemoryKind) => props.memories().used[kind] ?? 0;
  const groupUsedOf = (entries: MemoryEntry[]) =>
    entries.reduce((used, entry) => used + entry.size, 0);
  const limitOf = (kind: MemoryKind) => props.memories().limits[kind] ?? 0;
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
              <For each={props.rules()}>
                {(rule) => (
                  <div class="row">
                    <span class={`chip chip--${rule.effect}`}>
                      {t(`bot.rules.effect.${rule.effect}`)}
                    </span>
                    <span class="row__text">
                      <span class="row__name mono">{ruleName(rule)}</span>
                      <span class="row__meta">{scope(rule)}</span>
                      <Show when={ruleIssue(rule)}>
                        {(issue) => (
                          <span class="row__meta row__warning">
                            <Icon name="alert" size="sm" />
                            {issueText(issue())}
                          </span>
                        )}
                      </Show>
                    </span>
                    <IconButton
                      icon="x"
                      label={removeLabel(rule)}
                      class="row__remove"
                      disabled={props.busy()}
                      onClick={() => void props.onRuleRemove(rule.rule)}
                    />
                  </div>
                )}
              </For>
            </div>
          </Show>

          {/* The form adds rules for actions the Bot's Computer runs. A Local or
              SSH Computer runs those tools itself. A Hosted Computer runs them
              only on the Local Computers granted to it, so it keeps the note
              when it holds none; a rule for a call the Space answers still
              applies on a Hosted Bot, and the rows above list and remove it. */}
          <Show
            when={props.hosted() && targetComputers().length === 0}
            fallback={
              <form
                class="bot-form"
                onSubmit={(event) => {
                  event.preventDefault();
                  void props.addRule();
                }}
              >
                {/* The draft always names one concrete Computer, so a removed
                    grant or a moved Home cannot silently send the rule
                    elsewhere. A stale target keeps the rest of the draft and
                    asks for a fresh choice before the button enables. */}
                <Field label={t("botGrants.rules.computer")} forId="rule-computer">
                  <Show
                    when={props.ruleTargetState() !== "loading"}
                    fallback={
                      <Select id="rule-computer" name="rule_computer" value="" disabled>
                        <option value="">{t("common.loading")}</option>
                      </Select>
                    }
                  >
                    <Show when={props.ruleComputerStale()}>
                      <Banner tone="warning">{targetNotice()}</Banner>
                    </Show>
                    <Select
                      id="rule-computer"
                      name="rule_computer"
                      value={props.ruleComputerStale() ? "" : props.ruleComputer()}
                      disabled={props.busy()}
                      onChange={(event) => props.chooseRuleTarget(event.currentTarget.value)}
                    >
                      <Show when={props.ruleComputerStale()}>
                        <option value="" disabled>
                          {t("botGrants.rules.choose")}
                        </option>
                      </Show>
                      <For each={targetComputers()}>
                        {(known) => <option value={known.id}>{targetOptionLabel(known)}</option>}
                      </For>
                    </Select>
                  </Show>
                </Field>
                <div class="field-row">
                  <Field label={t("bot.rules.effect")}>
                    <SegmentedControl<Rule["effect"]>
                      label={t("bot.rules.effect")}
                      value={props.effect()}
                      items={[
                        { value: "ask", label: t("bot.rules.effect.ask") },
                        { value: "allow", label: t("bot.rules.effect.allow") },
                      ]}
                      onChange={(effect) => props.patch({ effect })}
                    />
                  </Field>
                  <Field label={t("bot.rules.tool")} forId="rule-tool">
                    <Select
                      id="rule-tool"
                      class="mono"
                      name="rule_tool"
                      value={props.tool()}
                      disabled={props.busy()}
                      onChange={(event) => props.patch({ tool: event.currentTarget.value })}
                    >
                      <option value="">{t("bot.rules.tool.choose")}</option>
                      <For each={TOOLS}>
                        {(tool) => <option value={tool}>{toolDisplayName(tool)}</option>}
                      </For>
                    </Select>
                  </Field>
                </div>
                {/* The record keeps one scope per tool: a shell rule names a
                    command prefix and a file rule names a path prefix. Switching
                    tools leaves the other draft in place but never submits it. */}
                <Show when={props.tool() === "shell"}>
                  <Field label={t("bot.rules.commandPrefix")} forId="rule-command">
                    <Input
                      id="rule-command"
                      class="mono"
                      name="rule_command"
                      placeholder="git"
                      value={props.command()}
                      disabled={props.busy()}
                      onInput={(event) => props.patch({ command: event.currentTarget.value })}
                    />
                  </Field>
                </Show>
                <Show
                  when={
                    props.tool() === "read_file" ||
                    props.tool() === "write_file" ||
                    props.tool() === "list_files"
                  }
                >
                  <Field label={t("bot.rules.pathPrefix")} forId="rule-path">
                    <Input
                      id="rule-path"
                      class="mono"
                      name="rule_path"
                      placeholder="/data"
                      value={props.path()}
                      disabled={props.busy()}
                      onInput={(event) => props.patch({ path: event.currentTarget.value })}
                    />
                  </Field>
                </Show>
                <div class="bot-section__foot">
                  <Button variant="primary" type="submit" disabled={props.busy() || !ruleReady()}>
                    {props.busy() ? t("bot.rules.adding") : t("bot.rules.add")}
                  </Button>
                </div>
              </form>
            }
          >
            <p class="bot-section__note">{t("bot.rules.hosted")}</p>
          </Show>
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
                    <span class="memory__capacity">
                      {t("bot.memory.capacity", {
                        used: formatBytes(usedOf(kind)),
                        limit: formatBytes(limitOf(kind)),
                      })}
                    </span>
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
                              <span class="memory__capacity">
                                {t("bot.memory.scopeCapacity", {
                                  used: formatBytes(groupUsedOf(group.entries)),
                                  limit: formatBytes(limitOf(kind)),
                                })}
                              </span>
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
                                        {`${authorOf(entry)} · ${sourceOf(entry)} · ${formatBytes(entry.size)}`}
                                      </span>
                                    </span>
                                    <Show when={entry.removable}>
                                      <div class="row__actions">
                                        {/* Only an entry the User reads has text to
                                        start from, so only that one edits. All
                                        its metadata stays clear either way. */}
                                        <Show when={entry.readable}>
                                          <button
                                            class="row__edit"
                                            type="button"
                                            aria-expanded={
                                              editing() === entry.memory ? "true" : "false"
                                            }
                                            aria-label={t("bot.memory.edit")}
                                            title={t("bot.memory.edit")}
                                            disabled={props.busy()}
                                            onClick={() => startEdit(entry)}
                                          >
                                            <Icon name="edit" size="sm" />
                                          </button>
                                        </Show>
                                        <button
                                          class="row__remove"
                                          type="button"
                                          aria-label={t("bot.memory.remove")}
                                          title={t("bot.memory.remove")}
                                          disabled={props.busy()}
                                          onClick={() => void props.onMemoryRemove(entry.memory)}
                                        >
                                          <Icon name="x" size="sm" />
                                        </button>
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
                                        <label class="field">
                                          <span class="field__label">{t("bot.memory.text")}</span>
                                          <textarea
                                            class="input"
                                            name="memory_edit_text"
                                            rows={3}
                                            value={editText()}
                                            disabled={props.busy()}
                                            onInput={(event) =>
                                              setEditText(event.currentTarget.value)
                                            }
                                          />
                                        </label>
                                        <div class="row__actions">
                                          <button
                                            class="btn btn--quiet"
                                            type="button"
                                            disabled={props.busy()}
                                            onClick={() => setEditing(null)}
                                          >
                                            {t("bot.memory.cancel")}
                                          </button>
                                          <button
                                            class="btn btn--primary"
                                            type="submit"
                                            disabled={props.busy() || editText().trim() === ""}
                                          >
                                            {t("bot.memory.save")}
                                          </button>
                                        </div>
                                      </form>
                                    </Show>
                                  </div>
                                )}
                              </For>
                            </div>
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
              <div class="field">
                <span class="field__label">{t("bot.memory.kind")}</span>
                <SegmentedControl<MemoryKind>
                  label={t("bot.memory.kind")}
                  value={addKind()}
                  items={KINDS.map((kind) => ({
                    value: kind,
                    label: t(`bot.memory.${kind}s`),
                  }))}
                  onChange={setAddKind}
                />
              </div>
            </div>
            <label class="field">
              <span class="field__label">{t("bot.memory.text")}</span>
              <textarea
                class="input"
                name="memory_text"
                rows={3}
                placeholder={t("bot.memory.placeholder")}
                value={addText()}
                disabled={props.busy()}
                onInput={(event) => setAddText(event.currentTarget.value)}
              />
            </label>
            <div class="bot-section__foot">
              <button
                class="btn btn--primary"
                type="submit"
                disabled={props.busy() || addText().trim() === ""}
              >
                {t("bot.memory.add")}
              </button>
            </div>
            <span class="field__hint">{t("bot.memory.add.hint")}</span>
          </form>
        </section>
      </Show>
    </>
  );
}
