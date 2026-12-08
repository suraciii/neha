import { createEffect, createSignal, For, Show } from "solid-js";
import type { Bot, VaultBots, VaultEntry, VaultKind, VaultUpdate } from "@/shared/api";
import { locale, type MessageKey, t } from "@/shared/i18n";
import { dayLabel, timeOfDay } from "@/shared/lib/format";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import type { SettingsReadStatus } from "../../model/store";
import { sameVaultBots } from "../../model/vault";
import type { SectionProps } from "./SectionProps";
import type { createVaultSectionState, VaultEditor } from "./sectionState";

// What a kind of Vault entry is called in the User's words. Only a secret can
// exist in this build; a kind the record still holds keeps the record's word.
function vaultKindLabel(kind: VaultKind): string {
  return kind === "secret" ? t("vault.kind.secret") : kind;
}

// The Bots an entry allows when it allows only some of them. A Space written
// before the field answers no list, and the row names none rather than failing
// the read.
function chosenBots(bots: VaultBots): string[] {
  return bots === "all" ? [] : (bots.chosen ?? []);
}

// Who may use a Vault entry: every Bot of this Space, or the ones the User
// chose. A chosen Bot the Space no longer names keeps its identifier, so the row
// never silently says fewer Bots than the entry allows.
function vaultBotsLabel(bots: VaultBots, known: Bot[]): string {
  if (bots === "all") return t("settings.vault.bots.all");
  const names = chosenBots(bots).map((id) => known.find((bot) => bot.id === id)?.name ?? id);
  return t("settings.vault.bots.chosen", { names: names.join(", ") });
}

// When one Vault entry last reached a Bot, in the reader's language. A Space
// written before the field answers no last use, and the row says nothing rather
// than claiming the entry was never used; a Bot that no longer exists leaves the
// time without a name.
function vaultLastUsedLabel(lastUsed: VaultEntry["last_used"]): string | null {
  if (lastUsed === undefined) return null;
  if (lastUsed === null) return t("settings.vault.neverUsed");
  // A record that names no readable time says nothing rather than showing an
  // empty date.
  if (typeof lastUsed.at !== "string") return null;
  const day = dayLabel(lastUsed.at, locale());
  const clock = timeOfDay(lastUsed.at);
  if (day === "" || clock === "") return null;
  const time = `${day} · ${clock}`;
  return lastUsed.bot_name == null
    ? t("settings.vault.lastUsed.unnamed", { time })
    : t("settings.vault.lastUsed", { time, name: lastUsed.bot_name });
}

// One Vault entry, with the row's actions and the one editor it can open.
// Editing starts from the entry as the record holds it and sends only the
// fields the User changed, so an untouched field keeps its value. Replacing
// sends the value once and the page forgets it with the form that held it: the
// row never shows a value.
function VaultRow(props: {
  entry: VaultEntry;
  bots: Bot[];
  busy: boolean;
  armed: boolean;
  editor: VaultEditor | null;
  error: string | null;
  onOpen: (form: VaultEditor["form"]) => void;
  onClose: () => void;
  onArm: () => void;
  onCancel: () => void;
  onRemove: () => Promise<void>;
  onUpdate: (input: VaultUpdate) => Promise<boolean>;
  onReplace: (entry: string, value: string) => Promise<boolean>;
  onDone: (note: MessageKey) => void;
}) {
  const entry = () => props.entry;
  // The editor this row owns; the dialog keeps one editor open for the whole
  // section, so another row's editor is not this row's.
  const form = () => (props.editor?.entry === entry().entry ? props.editor.form : null);
  const [label, setLabel] = createSignal("");
  const [hint, setHint] = createSignal("");
  const [everyBot, setEveryBot] = createSignal(true);
  const [chosen, setChosen] = createSignal<string[]>([]);
  const [value, setValue] = createSignal("");
  // The message a refused write showed, kept while that editor stays open.
  const [error, setError] = createSignal<string | null>(null);
  let editTrigger: HTMLButtonElement | undefined;
  let replaceTrigger: HTMLButtonElement | undefined;
  // The editor that was open when the draft was last built, so opening another
  // editor (or reopening this one) starts from the entry again.
  // The editor and entry the draft was built for. A last-use update keeps the
  // same entry id, so the draft survives; a row that now shows another entry
  // rebuilds from that entry instead of carrying a draft onto it.
  let opened: { form: VaultEditor["form"]; entry: string } | null = null;

  createEffect(
    () => {
      const currentForm = form();
      const currentEntry = entry();
      if (currentForm !== "edit") return { form: currentForm, id: currentEntry.entry } as const;
      // A Space written before a field answers no text; the editor starts
      // empty rather than holding an absent value.
      return {
        form: currentForm,
        id: currentEntry.entry,
        label: currentEntry.label ?? "",
        hint: currentEntry.hint ?? "",
        everyBot: currentEntry.bots === "all",
        chosen:
          currentEntry.bots === "all"
            ? props.bots.map((bot) => bot.id)
            : chosenBots(currentEntry.bots),
      } as const;
    },
    (draft) => {
      if (draft.form === null) {
        opened = null;
        // A closed editor leaves nothing of a write-only value behind in the
        // row, even though the page never shows it again.
        setValue("");
        return;
      }
      if (opened?.form === draft.form && opened.entry === draft.id) return;
      opened = { form: draft.form, entry: draft.id };
      setError(null);
      // Switching editors starts from nothing: a value typed into another form
      // or row is not this form's draft.
      setValue("");
      if (draft.form !== "edit") return;
      setLabel(draft.label);
      setHint(draft.hint);
      setEveryBot(draft.everyBot);
      setChosen(draft.chosen);
    },
  );

  const labelText = () => label().trim();
  const hintText = () => hint().trim();
  const nextBots = (): VaultBots => (everyBot() ? "all" : { chosen: [...chosen()] });
  // The args carry only what changed, so the Space keeps every field the User
  // did not touch.
  const changed = (): VaultUpdate => {
    const input: VaultUpdate = { entry: entry().entry };
    // Both sides are trimmed: the spaces a stored label or hint keeps around its
    // text are not a change the User made.
    if (labelText() !== (entry().label ?? "").trim()) input.label = labelText();
    if (hintText() !== (entry().hint ?? "").trim()) input.hint = hintText();
    // The held choice is compared in the shape the editor writes: a Space
    // written before the chosen list answers none, which is what the comparison
    // reads rather than failing.
    const heldBots = (): VaultBots =>
      entry().bots === "all" ? "all" : { chosen: chosenBots(entry().bots) };
    if (!sameVaultBots(nextBots(), heldBots())) input.bots = nextBots();
    return input;
  };
  const canSave = () => {
    const input = changed();
    return (
      !props.busy &&
      labelText() !== "" &&
      hintText() !== "" &&
      // A chosen list with no Bot allows no one, so the editor refuses it.
      (everyBot() || chosen().length > 0) &&
      (input.label !== undefined || input.hint !== undefined || input.bots !== undefined)
    );
  };

  // Escape inside an inline editor leaves that editor only: the Settings
  // dialog behind it stays open, and the row's own action takes the focus.
  createEffect(
    () => form(),
    (current) => {
      if (current === null) return;
      const closing = current;
      const onEscape = (event: KeyboardEvent) => {
        if (event.key !== "Escape") return;
        event.preventDefault();
        event.stopImmediatePropagation();
        if (props.busy) return;
        props.onClose();
        queueMicrotask(() => {
          if (closing === "replace") replaceTrigger?.focus();
          else editTrigger?.focus();
        });
      };
      document.addEventListener("keydown", onEscape, true);
      return () => document.removeEventListener("keydown", onEscape, true);
    },
  );

  function toggleEveryBot(next: boolean) {
    setEveryBot(next);
    // Choosing the Bots by hand starts from every Bot, so the User unchecks the
    // ones the entry is not for.
    if (!next) setChosen(props.bots.map((bot) => bot.id));
    setError(null);
  }

  function toggleChosen(id: string, next: boolean) {
    setChosen((current) =>
      next ? [...new Set([...current, id])] : current.filter((known) => known !== id),
    );
    setError(null);
  }

  async function saveEdit() {
    if (!canSave()) return;
    setError(null);
    if (await props.onUpdate(changed())) {
      props.onDone("settings.vault.edit.done");
      return;
    }
    setError(props.error ?? t("error.generic"));
  }

  async function saveReplace() {
    if (props.busy || value() === "") return;
    setError(null);
    if (await props.onReplace(entry().entry, value())) {
      // The page forgets the value with the form that held it.
      setValue("");
      props.onDone("settings.vault.replace.done");
      return;
    }
    setError(props.error ?? t("error.generic"));
  }

  return (
    <div class="row row--vault">
      <span class="row__text">
        <span class="row__name">{entry().label}</span>
        <span class="row__meta">
          {vaultKindLabel(entry().kind)} · {entry().hint}
        </span>
        <span class="row__meta">{vaultBotsLabel(entry().bots, props.bots)}</span>
        <Show when={vaultLastUsedLabel(entry().last_used)}>
          {(label) => <span class="row__meta">{label()}</span>}
        </Show>
        {/* Only an explicit false needs repair: a Space written before the
            flag answers no field, and its entries are readable. */}
        <Show when={entry().readable === false}>
          <span class="banner row__warning">
            <Icon name="alert" size="sm" />
            <span>
              <b>{t("settings.vault.readable.title")}</b> {t("settings.vault.readable.text")}
            </span>
          </span>
        </Show>
      </span>
      <div class="row__actions">
        <button
          ref={editTrigger}
          class="btn btn--quiet"
          type="button"
          aria-expanded={form() === "edit" ? "true" : "false"}
          disabled={props.busy}
          onClick={() => (form() === "edit" ? props.onClose() : props.onOpen("edit"))}
        >
          <Icon name="edit" size="sm" />
          {t("settings.vault.edit")}
        </button>
        <button
          ref={replaceTrigger}
          class="btn btn--quiet"
          type="button"
          aria-expanded={form() === "replace" ? "true" : "false"}
          disabled={props.busy}
          onClick={() => (form() === "replace" ? props.onClose() : props.onOpen("replace"))}
        >
          <Icon name="key" size="sm" />
          {t("settings.vault.replace")}
        </button>
        <InlineConfirm
          armed={props.armed}
          label={t("common.remove")}
          confirmLabel={t("settings.vault.remove.confirm")}
          hint={t("settings.vault.remove.hint")}
          disabled={props.busy}
          onArm={props.onArm}
          onCancel={props.onCancel}
          onConfirm={props.onRemove}
        />
      </div>
      <Show when={form() === "edit"}>
        <form
          class="row__editor"
          onSubmit={(event) => {
            event.preventDefault();
            void saveEdit();
          }}
        >
          <div class="field-row">
            <label class="field">
              <span class="field__label">{t("settings.vault.field.label")}</span>
              <input
                class="input"
                name="vault_label"
                maxlength={80}
                value={label()}
                onInput={(event) => {
                  setLabel(event.currentTarget.value);
                  setError(null);
                }}
              />
            </label>
            <label class="field">
              <span class="field__label">{t("settings.vault.field.hint")}</span>
              <input
                class="input"
                name="vault_hint"
                maxlength={200}
                value={hint()}
                onInput={(event) => {
                  setHint(event.currentTarget.value);
                  setError(null);
                }}
              />
            </label>
          </div>
          <div class="field">
            <span class="field__label">{t("settings.vault.field.bots")}</span>
            <label class="check">
              <input
                type="checkbox"
                name="vault_bots_all"
                checked={everyBot()}
                disabled={props.busy}
                onChange={(event) => toggleEveryBot(event.currentTarget.checked)}
              />
              <span>{t("settings.vault.field.allBots")}</span>
            </label>
            <Show when={!everyBot()}>
              <For each={props.bots}>
                {(bot) => (
                  <label class="check">
                    <input
                      type="checkbox"
                      name={`vault_bot_${bot.id}`}
                      checked={chosen().includes(bot.id)}
                      disabled={props.busy}
                      onChange={(event) => toggleChosen(bot.id, event.currentTarget.checked)}
                    />
                    <span>{bot.name}</span>
                  </label>
                )}
              </For>
            </Show>
          </div>
          <Show when={error()}>
            <p class="form__error" role="alert">
              {error()}
            </p>
          </Show>
          <div class="panel__foot panel__foot--end">
            <button
              class="btn btn--quiet"
              type="button"
              disabled={props.busy}
              onClick={props.onClose}
            >
              {t("common.cancel")}
            </button>
            <button class="btn btn--primary" type="submit" disabled={!canSave()}>
              {t("common.save")}
            </button>
          </div>
        </form>
      </Show>
      <Show when={form() === "replace"}>
        <form
          class="row__editor"
          onSubmit={(event) => {
            event.preventDefault();
            void saveReplace();
          }}
        >
          <label class="field">
            <span class="field__label">{t("settings.vault.field.value")}</span>
            <input
              class="input"
              name="vault_value"
              type="password"
              autocomplete="off"
              value={value()}
              onInput={(event) => {
                setValue(event.currentTarget.value);
                setError(null);
              }}
            />
            <span class="field__hint">{t("settings.vault.replace.note")}</span>
          </label>
          <Show when={error()}>
            <p class="form__error" role="alert">
              {error()}
            </p>
          </Show>
          <div class="panel__foot panel__foot--end">
            <button
              class="btn btn--quiet"
              type="button"
              disabled={props.busy}
              onClick={props.onClose}
            >
              {t("common.cancel")}
            </button>
            <button class="btn btn--primary" type="submit" disabled={props.busy || value() === ""}>
              {t("settings.vault.replace.action")}
            </button>
          </div>
        </form>
      </Show>
    </div>
  );
}

export default function VaultSection(
  props: SectionProps & {
    state: ReturnType<typeof createVaultSectionState>;
    vault: VaultEntry[];
    bots: Bot[];
    status: SettingsReadStatus;
    busy: boolean;
    error: string | null;
    onRefresh: () => Promise<void>;
    onVaultRemove: (entry: string) => Promise<boolean>;
    onVaultUpdate: (input: VaultUpdate) => Promise<boolean>;
    onVaultReplace: (entry: string, value: string) => Promise<boolean>;
  },
) {
  const { armedRemove, setArmedRemove, editor, setEditor } = props.state;
  // A Space written before the listing answers no entries at all; the section
  // shows the empty state it already has instead of reading `.length` off
  // nothing.
  const vault = () => props.vault ?? [];
  // The Vault entry the User armed with a first press. Removing one discards the
  // value the Bot may use, so it asks twice.
  async function remove(entry: string) {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onVaultRemove(entry)) {
      setArmedRemove(null);
      noteWrite("settings.vault.remove.done");
    }
  }

  // Opens one entry's editor, closing whatever editor was open. The removal a
  // first press armed is disarmed, so the row does not ask for two answers.
  function openEditor(entry: string, form: VaultEditor["form"]) {
    props.onNote(null);
    setArmedRemove(null);
    setEditor({ entry, form });
  }

  function closeEditor() {
    setEditor(null);
  }

  // A finished write closes its editor. A failed follow-up read does not undo
  // the saved write, so the note distinguishes that from a plain success.
  function noteWrite(note: MessageKey) {
    setEditor(null);
    props.onNote(props.status === "error" ? "settings.vault.write.readFailed" : note);
  }

  return (
    <Show when={props.shown}>
      <section class="settings-section">
        <h2 class="settings-section__title">{t("settings.section.vault")}</h2>
        <p class="panel__note">{t("settings.vault.hint")}</p>
        <Show when={props.status === "error"}>
          <div class="panel__foot panel__foot--end">
            <p class="panel__note">{t("settings.read.error")}</p>
            <button
              class="btn btn--quiet"
              type="button"
              disabled={props.status === "loading"}
              onClick={() => void props.onRefresh()}
            >
              {t("common.retry")}
            </button>
          </div>
        </Show>
        <Show when={props.status === "idle" || props.status === "loading"}>
          <p class="rows__empty" role="status">
            {t("common.loading")}
          </p>
        </Show>
        <Show
          when={vault().length > 0}
          fallback={
            <Show when={props.status === "ready"}>
              <div class="side-empty settings-vault__empty">
                <p class="side-empty__title">{t("settings.vault.empty.title")}</p>
                <p class="side-empty__text">{t("settings.vault.empty.text")}</p>
              </div>
            </Show>
          }
        >
          <div class="rows">
            {/* keyed={false} rather than the default keyed list: a
                last-use update replaces the entry object, and the row
                must keep the draft its editor holds. */}
            <For each={vault()} keyed={false}>
              {(entry) => (
                <VaultRow
                  entry={entry()}
                  bots={props.bots}
                  busy={props.busy}
                  armed={armedRemove() === entry().entry}
                  editor={editor()}
                  error={props.error}
                  onOpen={(form) => openEditor(entry().entry, form)}
                  onClose={closeEditor}
                  onArm={() => setArmedRemove(entry().entry)}
                  onCancel={() => setArmedRemove(null)}
                  onRemove={() => remove(entry().entry)}
                  onUpdate={(input) => props.onVaultUpdate(input)}
                  onReplace={(target, value) => props.onVaultReplace(target, value)}
                  onDone={noteWrite}
                />
              )}
            </For>
          </div>
        </Show>
      </section>
    </Show>
  );
}
