import {
  type Accessor,
  createEffect,
  createMemo,
  createSignal,
  For,
  onCleanup,
  onSettled,
  Show,
} from "solid-js";
import type { Bot, BotListEntry, Commands, VaultBots, VaultEntry } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { dayLabel, timeOfDay } from "@/shared/lib/format";
import { vaultShownValues, vaultTemplateLabel } from "@/shared/lib/vault";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import "./VaultTab.css";

interface VaultTabProps {
  // The command transport the tab reads and writes through. The panel's Bot
  // page owns no record subscription, so the tab reads when it opens and again
  // after each write it makes.
  commands: Commands;
  // The Bot whose page is open. The signed-in reader's Vault entries decide
  // what it may use for them, and the tab writes only the entries they own.
  bot: Accessor<Bot>;
  // How many Vault changes the page has heard since it opened, when the page
  // supplies the counter. A grant or revocation made elsewhere moves it, so the
  // open tab reads its list again without polling. A page (or a test) that
  // supplies none keeps the tab to its opening read and its own writes.
  vaultEvents: Accessor<number | undefined>;
}

type ReadState = "idle" | "loading" | "ready" | "error";

// The Space's word for a write it refused. A conflict says the entry's Bots
// changed under this tab's read, so the Space's own sentence is the useful one;
// every other refusal takes the shared naming.
function writeRefusal(reason: unknown): string {
  if (
    reason instanceof ProtocolError &&
    reason.code === "conflict" &&
    reason.message.trim() !== ""
  ) {
    return reason.message;
  }
  return messageFor(reason);
}

// The Bots a chosen entry allows, or an empty list for an entry every Bot may
// use. The Space keeps the record; the tab only reads it.
function chosenBots(bots: VaultBots): string[] {
  return bots === "all" ? [] : bots.chosen;
}

// Whether this Bot may use one entry: every Bot may use an All entry, and a
// chosen entry names it.
function mayUse(entry: VaultEntry, bot: string): boolean {
  return entry.bots === "all" || chosenBots(entry.bots).includes(bot);
}

// What an entry's template is called in the reader's language. A legacy entry
// names no template and is the single secret every record before schemas held.
function templateLabel(entry: VaultEntry): string {
  return vaultTemplateLabel(entry.template) ?? t("vault.kind.secret");
}

// When one entry last reached a Bot, in the reader's language. A Space written
// before the field answers no last use; a Bot that no longer exists leaves the
// time without a name.
function lastUsedLabel(entry: VaultEntry): string | null {
  const lastUsed = entry.last_used;
  if (lastUsed === undefined) return null;
  if (lastUsed === null) return t("vault.row.neverUsed");
  if (typeof lastUsed.at !== "string") return null;
  const day = dayLabel(lastUsed.at, locale());
  const clock = timeOfDay(lastUsed.at);
  if (day === "" || clock === "") return null;
  const time = `${day} · ${clock}`;
  return lastUsed.bot_name == null
    ? t("vault.row.lastUsed.unnamed", { time })
    : t("vault.row.lastUsed", { time, name: lastUsed.bot_name });
}

export default function VaultTab(props: VaultTabProps) {
  // The entries the reader owns, as vault_list answers them. The listing hides
  // one-Run entries, so a Run-only grant never shows here.
  const [entries, setEntries] = createSignal<VaultEntry[]>([]);
  // The Bots the Space lists, so an entry granted to some Bots names them.
  const [bots, setBots] = createSignal<BotListEntry[]>([]);
  const [read, setRead] = createSignal<ReadState>("idle");
  // The entry the grant picker names, and the entry a write is on its way for.
  const [selected, setSelected] = createSignal("");
  const [writing, setWriting] = createSignal<string | null>(null);
  // The removal a first press armed. One row asks at a time.
  const [armed, setArmed] = createSignal<string | null>(null);
  // The Space's refusal, shown beside the action that asked for the write.
  const [grantError, setGrantError] = createSignal<string | null>(null);
  const [revokeErrors, setRevokeErrors] = createSignal<Record<string, string>>({});
  // A background read that failed: the rows stand, but a write based on them
  // may meet a Space that changed since the tab last read.
  const [syncFailed, setSyncFailed] = createSignal(false);
  // What the last write left behind, and a read that could not follow it.
  const [note, setNote] = createSignal<string | null>(null);
  // The entries that may use this Bot and the entries it still cannot use. A
  // chosen list that already names every entry leaves no grant to make.
  const isGrantable = (entry: VaultEntry): boolean =>
    entry.readable !== false &&
    entry.bots !== "all" &&
    !chosenBots(entry.bots).includes(props.bot().id);
  const allowed = createMemo(() =>
    entries()
      .filter((entry) => mayUse(entry, props.bot().id))
      .sort((left, right) => left.label.localeCompare(right.label)),
  );
  // An unreadable entry hands no value to any Bot, so granting it would change
  // nothing the Bot can use until the value is replaced.
  const grantable = createMemo(() =>
    entries()
      .filter(isGrantable)
      .sort((left, right) => left.label.localeCompare(right.label)),
  );
  const selectedEntry = createMemo(() => grantable().find((entry) => entry.entry === selected()));
  // The listing read's place in the order reads were started: a late answer
  // about the Bot the panel showed before never replaces the current one.
  let generation = 0;
  let shown = "";
  // The record change count the tab last read for, so only a later change asks
  // for another read. It starts as the count the tab opened with.
  let synced: number | null = null;
  // A Vault change that arrived while the opening read was still on its way.
  // It is followed once that read settles, so a background read can never take
  // the loading state's place and then fail, discarding the one answer the tab
  // is waiting to show.
  let pendingSync = false;

  async function load() {
    const request = ++generation;
    setRead("loading");
    try {
      const answer = await props.commands.command("vault_list", {});
      if (request !== generation) return;
      adopt(answer.entries ?? [], true);
      setRead("ready");
      setSyncFailed(false);
    } catch {
      if (request !== generation) return;
      setRead("error");
    } finally {
      // A newer read owns the state when this one lost its place, so only the
      // read the tab still follows follows the change that waited for it.
      if (request === generation) flushPendingSync();
    }
  }

  // A write succeeded, so the tab reads again. A read that fails here does not
  // undo the write; it says the list could not follow it.
  async function reread(background = false) {
    const request = ++generation;
    try {
      const answer = await props.commands.command("vault_list", {});
      if (request !== generation) return;
      adopt(answer.entries ?? [], false);
      // The list a read carries is current, so it settles any loading state
      // that is somehow still showing.
      if (read() !== "ready") setRead("ready");
      setSyncFailed(false);
    } catch {
      if (request !== generation) return;
      // A background read that fails leaves the list it already shows alone; a
      // write based on it may meet a Space that changed since. It never leaves
      // a loading state it did not own: with no answer to show, the read
      // failure and its retry are the honest state.
      if (read() === "loading" || read() === "idle") {
        setRead("error");
        return;
      }
      if (background) setSyncFailed(true);
      // A read after a write the reader made says the write stands but the list
      // is stale.
      else setNote(t("settings.vault.write.readFailed"));
    }
  }

  function flushPendingSync() {
    if (!pendingSync) return;
    pendingSync = false;
    void reread(true);
  }

  function adopt(next: VaultEntry[], initial: boolean) {
    setEntries(next);
    if (initial) {
      setSelected("");
      setArmed(null);
      setGrantError(null);
      setRevokeErrors({});
      return;
    }
    // A refresh keeps what the reader was doing: an unrelated Vault change must
    // not cancel a picked grant or an armed removal. Only the answers whose
    // entry the Space no longer offers are dropped.
    const picked = selected();
    if (picked !== "" && !next.some((entry) => entry.entry === picked && isGrantable(entry))) {
      setSelected("");
      setGrantError(null);
    }
    const removing = armed();
    if (
      removing !== null &&
      !next.some(
        (entry) =>
          entry.entry === removing && entry.bots !== "all" && mayUse(entry, props.bot().id),
      )
    ) {
      // The row that armed the removal is gone: another client revoked this
      // Bot, so the confirmation no longer names an action the reader started.
      setArmed(null);
    }
  }

  // How one entry's Bots are named. A deleted Bot stays in the record as a
  // bare identifier, which is not a name a reader should meet, so the row
  // names the Bots that still exist; this Bot is always one of them here.
  function accessLabel(entry: VaultEntry): string {
    if (entry.bots === "all") return t("vault.row.bots.all");
    const names = chosenBots(entry.bots).flatMap((id) => {
      const known = bots().find((candidate) => candidate.id === id);
      return known ? [known.name] : [];
    });
    if (names.length === 0) names.push(props.bot().name);
    return t("vault.row.bots.chosen", { names: names.join(", ") });
  }

  // Granting widens one chosen entry with this Bot. An All entry already allows
  // every Bot, so the picker never offers it.
  async function grant() {
    const entry = selectedEntry();
    const bot = props.bot();
    if (!entry || writing() !== null || entry.bots === "all") return;
    const current = chosenBots(entry.bots);
    const next = current.includes(bot.id) ? current : [...current, bot.id];
    setGrantError(null);
    setNote(null);
    setWriting(entry.entry);
    try {
      await props.commands.command("vault_update", {
        entry: entry.entry,
        bots: { chosen: next },
        // The Bots this tab read. If another client moved them, the Space
        // refuses the write and the list below reads the change instead of
        // overwriting it.
        expected_bots: entry.bots,
      });
      setNote(t("vault.panel.note.granted"));
      await reread();
    } catch (reason) {
      setGrantError(writeRefusal(reason));
      // The Space refused the write against the Bots this tab read. Another
      // client may have changed the entry since, so read the list again and
      // keep the refusal until the reader answers it.
      void reread(true);
    } finally {
      setWriting(null);
    }
  }

  // Revoking takes this Bot out of one chosen entry and leaves the entry
  // itself: an entry with no Bot left is paused, not deleted. An All entry
  // cannot be narrowed here without changing every future Bot, so it carries
  // no revoke control at all.
  async function revoke(entry: VaultEntry) {
    if (writing() !== null || entry.bots === "all") return;
    const remaining = chosenBots(entry.bots).filter((id) => id !== props.bot().id);
    setNote(null);
    setGrantError(null);
    setRevokeErrors((errors) => {
      const next = { ...errors };
      delete next[entry.entry];
      return next;
    });
    setWriting(entry.entry);
    try {
      await props.commands.command("vault_update", {
        entry: entry.entry,
        bots: { chosen: remaining },
        expected_bots: entry.bots,
      });
      setArmed(null);
      setNote(t("vault.panel.note.revoked"));
      await reread();
    } catch (reason) {
      setRevokeErrors((errors) => ({ ...errors, [entry.entry]: writeRefusal(reason) }));
      // Show the Space's refusal beside the row and read the list again, so a
      // retry starts from the Bots the Space actually holds.
      void reread(true);
    } finally {
      setWriting(null);
    }
  }

  // The panel shows one Bot at a time: opening another Bot starts from what the
  // Space says about that one.
  createEffect(
    () => props.bot().id,
    (id) => {
      if (id === shown) return;
      shown = id;
      setEntries([]);
      setArmed(null);
      setNote(null);
      setGrantError(null);
      setRevokeErrors({});
      setSelected("");
      synced = props.vaultEvents() ?? null;
      pendingSync = false;
      void load();
    },
  );
  // While the tab is open it follows Vault changes: a grant or revocation
  // another surface made reaches the list without the reader closing the panel.
  // The tab mounts only while its tab is chosen, so a hidden pane never reads.
  createEffect(
    () => props.vaultEvents(),
    (events) => {
      if (events === undefined) return;
      // A page that supplies the counter after the tab opened bases the tab's
      // first following read on the count it supplies then.
      if (synced === null) {
        synced = events;
        return;
      }
      if (events === synced || shown === "") return;
      synced = events;
      // The read already under way owns the loading state. A change that
      // arrived meanwhile waits for it instead of superseding it: if its own
      // read failed, the generation guard would discard the answer the loading
      // state is waiting to show and the tab would never leave it.
      if (read() === "loading" || read() === "idle") {
        pendingSync = true;
        return;
      }
      void reread(true);
    },
  );
  // The Space lists the Bots whose names an entry's access line carries. A read
  // that fails leaves the line with the names the tab can still know.
  onSettled(() => {
    void props.commands
      .command("bot_list")
      .then(setBots)
      .catch(() => setBots([]));
  });
  onCleanup(() => {
    generation += 1;
    pendingSync = false;
  });

  return (
    <section class="bot-section bot-vault" aria-label={t("vault.title")}>
      <h2 class="bot-section__title">{t("vault.title")}</h2>
      <p class="bot-section__note">{t("vault.panel.subtitle", { name: props.bot().name })}</p>

      <Show when={note()}>
        {(message) => (
          <p class="bot-vault__note" role="status">
            {message()}
          </p>
        )}
      </Show>

      {/* The rows stay, but the Space could not be read again: a grant or
          removal based on them may meet a Space that changed since. Retry reads
          again without dropping the list the reader already has. */}
      <Show when={read() === "ready" && syncFailed()}>
        <p class="bot-vault__stale" role="status">
          <Icon name="alert" size="sm" />
          <span>{t("vault.error.read")}</span>
          <button class="link-btn" type="button" onClick={() => void reread(true)}>
            {t("common.retry")}
          </button>
        </p>
      </Show>

      <Show when={read() === "idle" || read() === "loading"}>
        <p class="rows__empty" role="status">
          {t("vault.loading")}
        </p>
      </Show>

      <Show when={read() === "error"}>
        <div class="side-empty" role="alert">
          <p class="side-empty__title">{t("vault.error.title")}</p>
          <p class="side-empty__text">{t("vault.error.text")}</p>
          <button
            class="btn btn--quiet btn--sm side-empty__retry"
            type="button"
            onClick={() => void load()}
          >
            {t("common.retry")}
          </button>
        </div>
      </Show>

      <Show when={read() === "ready"}>
        <Show
          when={entries().length > 0}
          fallback={
            <div class="side-empty">
              <p class="side-empty__title">{t("vault.empty.title")}</p>
            </div>
          }
        >
          {/* A grant is a widening, so it needs no answer beyond choosing the
              entry and pressing once. The picker never offers an All entry:
              that one already allows this Bot. */}
          <Show when={grantable().length > 0}>
            <form
              class="bot-vault__grant"
              onSubmit={(event) => {
                event.preventDefault();
                void grant();
              }}
            >
              <label class="field bot-vault__choose">
                <span class="field__label">{t("vault.panel.grant.choose")}</span>
                <select
                  class="input"
                  name="vault_grant"
                  aria-label={t("vault.panel.grant.choose")}
                  disabled={writing() !== null}
                  value={selected()}
                  onChange={(event) => {
                    setSelected(event.currentTarget.value);
                    setGrantError(null);
                  }}
                >
                  <option value="">{t("vault.field.choose")}</option>
                  {/* keyed={false} keeps the option elements when a
                      background read answers, so the picker keeps the entry
                      the reader chose instead of resetting to its placeholder. */}
                  <For each={grantable()} keyed={false}>
                    {(entry) => (
                      <option value={entry().entry}>
                        {entry().label} · {entry().name}
                      </option>
                    )}
                  </For>
                </select>
              </label>
              <button
                class="btn btn--quiet"
                type="submit"
                disabled={selectedEntry() === undefined || writing() !== null}
                aria-label={
                  selectedEntry() === undefined
                    ? undefined
                    : t("vault.panel.grant.label", {
                        name: props.bot().name,
                        entry: selectedEntry()?.label ?? "",
                      })
                }
              >
                {writing() === selected() ? t("common.working") : t("vault.panel.grant.action")}
              </button>
            </form>
            <Show when={grantError()}>
              {(message) => (
                <p class="field__error" role="alert">
                  {message()}
                </p>
              )}
            </Show>
          </Show>

          <div class="bot-vault__group">
            <h3 class="bot-section__sub">{t("vault.panel.granted")}</h3>
            <Show
              when={allowed().length > 0}
              fallback={
                <p class="rows__empty">{t("vault.panel.empty", { name: props.bot().name })}</p>
              }
            >
              <div class="rows">
                <For each={allowed()}>
                  {(entry) => (
                    <div class="row row--vault" data-vault-entry={entry.entry}>
                      <div class="row__text">
                        <span class="row__name">{entry.label}</span>
                        <span class="row__meta">
                          <code class="mono">{entry.name}</code> · {templateLabel(entry)}
                          <Show when={lastUsedLabel(entry)}>
                            {(lastUsed) => <> · {lastUsed()}</>}
                          </Show>
                        </span>
                        <Show when={entry.hint}>
                          <span class="row__meta">{entry.hint}</span>
                        </Show>
                        <Show when={vaultShownValues(entry).length > 0}>
                          <span class="row__meta bot-vault__meta">
                            <For each={vaultShownValues(entry)}>
                              {(value) => (
                                <span
                                  class="bot-vault__value"
                                  title={`${value.title}: ${value.text}`}
                                >
                                  {value.title}: {value.text}
                                </span>
                              )}
                            </For>
                          </span>
                        </Show>
                        <Show when={(entry.variables ?? []).length > 0}>
                          <span class="row__meta bot-vault__meta">
                            <For each={entry.variables ?? []}>
                              {(variable) => (
                                <span class="bot-vault__variable">
                                  <Icon name={variable.file ? "file" : "terminal"} size="sm" />
                                  {variable.file
                                    ? t("vault.row.variable.file", {
                                        name: variable.variable,
                                      })
                                    : t("vault.row.variable.env", {
                                        name: variable.variable,
                                      })}
                                </span>
                              )}
                            </For>
                          </span>
                        </Show>
                        <span class="row__meta">
                          <span class="badge bot-vault__access">{accessLabel(entry)}</span>
                        </span>
                        <Show when={entry.bots === "all"}>
                          <p class="row__meta">{t("vault.panel.allBots.hint")}</p>
                        </Show>
                        <Show when={entry.readable === false}>
                          <p class="bot-vault__attention">
                            <Icon name="alert" size="sm" />
                            <span>
                              <strong>{t("vault.row.needsAttention.title")}</strong> —{" "}
                              {t("vault.row.needsAttention.text")}
                            </span>
                          </p>
                        </Show>
                        <Show when={revokeErrors()[entry.entry]}>
                          {(message) => (
                            <p class="field__error" role="alert">
                              {message()}
                            </p>
                          )}
                        </Show>
                      </div>
                      {/* An All entry allows every Bot, so a per-Bot removal
                          here would silently change what every future Bot may
                          use. The row says so by carrying no revoke control. */}
                      <Show when={entry.bots !== "all"}>
                        <div class="row__actions">
                          <InlineConfirm
                            armed={armed() === entry.entry}
                            label={t("vault.panel.revoke")}
                            ariaLabel={t("vault.panel.revoke.label", {
                              name: props.bot().name,
                              entry: entry.label,
                            })}
                            confirmLabel={t("vault.panel.revoke.confirm")}
                            hint={t("vault.panel.revoke.label", {
                              name: props.bot().name,
                              entry: entry.label,
                            })}
                            disabled={writing() !== null && writing() !== entry.entry}
                            onArm={() => {
                              setArmed(entry.entry);
                              setNote(null);
                              setGrantError(null);
                            }}
                            onCancel={() => setArmed(null)}
                            onConfirm={() => revoke(entry)}
                          />
                        </div>
                      </Show>
                    </div>
                  )}
                </For>
              </div>
            </Show>
          </div>
        </Show>
      </Show>
    </section>
  );
}
