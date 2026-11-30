import qrcode from "qrcode-generator";
import { createEffect, createMemo, createSignal, For, onCleanup, onSettled, Show } from "solid-js";
import type {
  Account,
  Bot,
  CatalogStatus,
  CatalogVendor,
  Computer,
  CreatedInvitation,
  Invitation,
  Model,
  Provider,
  Role,
  Session,
  ThinkingLevel,
  User,
  VaultBots,
  VaultEntry,
  VaultKind,
  VaultUpdate,
} from "@/shared/api";
import { locale, type MessageKey, t } from "@/shared/i18n";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import { dayLabel, timeOfDay } from "@/shared/lib/format";
import { setTheme, type ThemePreference, themePreference } from "@/shared/lib/theme";
import Icon from "@/shared/ui/Icon";
import { reachesOnlyLocally } from "../model/reach";
import type { SettingsSection } from "../model/settings";
import type { AdminComputer, DesktopCapability } from "../model/store";
import { sameVaultBots } from "../model/vault";
// What each section is called in the User's words, and the glyph its row shows.
export const SETTINGS_SECTIONS: { section: SettingsSection; icon: string }[] = [
  { section: "providers", icon: "server" },
  { section: "models", icon: "cpu" },
  { section: "computers", icon: "monitor" },
  { section: "vault", icon: "lock" },
  { section: "members", icon: "users" },
  { section: "invitations", icon: "message" },
  { section: "devices", icon: "key" },
  { section: "catalog", icon: "book" },
  { section: "account", icon: "shield" },
  { section: "appearance", icon: "contrast" },
];

// The three theme choices the Appearance section offers, in the order it offers
// them: the default first, then the two pinned themes.
const THEME_CHOICES: {
  value: ThemePreference;
  label: MessageKey;
  hint: MessageKey;
  icon: string;
}[] = [
  {
    value: "system",
    label: "settings.appearance.system",
    hint: "settings.appearance.system.hint",
    icon: "monitor",
  },
  {
    value: "light",
    label: "settings.appearance.light",
    hint: "settings.appearance.light.hint",
    icon: "sun",
  },
  {
    value: "dark",
    label: "settings.appearance.dark",
    hint: "settings.appearance.dark.hint",
    icon: "moon",
  },
];

// The protocols a connection may name under Advanced.
const PROTOCOLS = ["chat_completions", "openai_responses", "anthropic_messages"] as const;

// What each protocol is called in the Admin's words.
const PROTOCOL_LABEL: Record<string, MessageKey> = {
  chat_completions: "settings.protocol.chat_completions",
  openai_responses: "settings.protocol.openai_responses",
  anthropic_messages: "settings.protocol.anthropic_messages",
};

// How much thought a Model can give, cheapest first.
const LEVELS: ThinkingLevel[] = ["off", "minimal", "low", "medium", "high", "max"];

// What each role is called in the User's words.
const ROLE_LABEL: Record<Role, MessageKey> = {
  owner: "settings.people.role.owner",
  admin: "settings.people.role.admin",
  member: "settings.people.role.member",
};

// What a kind of Vault entry is called in the User's words. Only a secret can
// exist in this build; a kind the record still holds keeps the record's word.
function vaultKindLabel(kind: VaultKind): string {
  return kind === "secret" ? t("vault.kind.secret") : kind;
}

interface SettingsDialogProps {
  account: Account;
  providers: Provider[];
  models: Model[];
  // Every Computer this Space can use, which is what the Computers section lists.
  computers: Computer[];
  // Every Bot, so a Computer says which Bots work on it.
  bots: Bot[];
  // Every vendor the catalog knows that this Space can connect.
  vendors: CatalogVendor[];
  catalog: CatalogStatus | null;
  // The Space's Users, in the order they joined, and the one invitation that
  // still admits a User. A Member reads the Users; only the Space Owner and the
  // Admins read the invitation.
  users: User[];
  invitation: Invitation | null;
  // Whether a User who joins receives My Bot. Every User reads it; only the
  // Space Owner and the Admins change it.
  welcomeBot: boolean;
  // Whether this Space runs managed Desktops and how many the caller may hold.
  computersCapability: DesktopCapability;
  // Every Hosted Computer, for the Space Owner or an Admin.
  adminComputers: AdminComputer[];
  // The clients signed in as this User, which the Account section lists.
  sessions: Session[];
  // The signed-in User's Vault entries. A value is never part of one.
  vault: VaultEntry[];
  // The section the dialog shows on the right, or null until the User chooses
  // one. The dialog remembers the choice while the page lives.
  section: SettingsSection | null;
  // A narrow viewport shows one pane at a time: the section list, or the chosen
  // section with Back returning to the list.
  mobile: boolean;
  // A write is on its way to the Space.
  busy: boolean;
  error: string | null;
  // Chooses the section beside the list, or null to show the list alone on a
  // narrow viewport.
  onSection: (section: SettingsSection | null) => void;
  // Closes the dialog, returning focus to the account menu that opened it.
  onClose: () => void;
  // Creates a Hosted Computer with the name and sharing the User chooses.
  onCreate: (input: { name: string; sharing: Computer["sharing"] }) => Promise<boolean>;
  // Renames a Desktop.
  onRename: (computer: string, name: string) => Promise<boolean>;
  // Changes the Space's Desktop quotas; only the Space Owner or an Admin may.
  onSetDesktopQuotas: (perUser: number, perSpace: number) => Promise<boolean>;
  // Force-stops any listed Hosted Computer's worker.
  onStopAdminComputer: (computer: string) => Promise<boolean>;
  // Opens one Bot's Chat and Screen from its Desktop row.
  onOpenDesktop: (bot: string) => void;
  // Wakes or stops a managed Desktop.
  onWake: (computer: string) => Promise<boolean>;
  onStop: (computer: string) => Promise<boolean>;
  // Deletes an empty Desktop, once its owner confirms it.
  onDelete: (computer: string) => Promise<boolean>;
  // Makes an exclusive Hosted Computer shared, so another Bot may use it.
  onShare: (computer: string) => Promise<boolean>;
  // Clears a Hosted Computer's Workspace, once the Admin confirms it.
  onReset: (computer: string) => Promise<boolean>;
  // Adds a Local Computer whose machine printed a pairing code.
  onAdd: (code: string) => Promise<boolean>;
  // Revokes a Local Computer's credential and disconnects its daemon.
  onRevoke: (computer: string) => Promise<boolean>;
  // Approves a CLI's device code, signing that terminal in as this account.
  onApproveDevice: (code: string) => Promise<boolean>;
  onConnect: (input: {
    vendor: string;
    apiKey: string;
    baseUrl: string | null;
    protocol: string | null;
    thinking: ThinkingLevel | null;
  }) => Promise<boolean>;
  onRefresh: (provider: string) => Promise<boolean>;
  onDefault: (model: string) => Promise<boolean>;
  // Replaces the values a manual Model sends for its thinking levels, or
  // resets them to the protocol's defaults when the levels are null.
  onThinking: (
    model: string,
    levels: { level: ThinkingLevel; api: string | null }[] | null,
  ) => Promise<boolean>;
  onCatalog: () => Promise<boolean>;
  // Makes an invitation and answers it once, so its link and QR code show in
  // the panel that creates them. The Space never reads the link back.
  onInvite: () => Promise<CreatedInvitation | null>;
  // Revokes the pending invitation.
  onRevokeInvitation: (invitation: string) => Promise<boolean>;
  // Changes another User's role; only the Space Owner may.
  onSetRole: (user: string, role: "admin" | "member") => Promise<boolean>;
  // Gives the Space to another User; only the Space Owner may.
  onTransfer: (user: string) => Promise<boolean>;
  // Turns the First Bot setting on or off; only the Space Owner or an Admin may.
  onWelcomeBot: (value: boolean) => Promise<boolean>;
  // Ends one of the User's other sessions.
  onRevokeSession: (session: string) => Promise<boolean>;
  // Signs this client out, or every client of the User out.
  onSignOut: () => void;
  onSignOutEverywhere: () => Promise<boolean>;
  // Changes the User's password, which ends the User's other sessions.
  onChangePassword: (current: string, next: string) => Promise<boolean>;
  // Removes one Vault entry the reader owns. The value is never read back.
  onVaultRemove: (entry: string) => Promise<boolean>;
  // Changes one Vault entry's label, hint, or Bots. Only the named fields
  // change; the Space keeps the rest.
  onVaultUpdate: (input: VaultUpdate) => Promise<boolean>;
  // Replaces one Vault entry's value. The value is write-only and never read
  // back.
  onVaultReplace: (entry: string, value: string) => Promise<boolean>;
}

// What each role is called in the User's words.
function roleLabel(role: Role): string {
  return t(ROLE_LABEL[role]);
}

// What a session's client kind is called in the User's words. A kind this build
// does not know reads as the Space recorded it.
function sessionKind(kind: string): string {
  if (kind === "browser") return t("settings.account.kind.browser");
  if (kind === "cli") return t("settings.account.kind.cli");
  return kind;
}

// What one session is called: the client's kind and the name it gave itself,
// which the Space leaves empty when the client gave none.
function sessionLabel(session: Session): string {
  const kind = sessionKind(session.kind);
  return session.name === "" ? kind : `${kind} (${session.name})`;
}

// When a session signed in or last used it, in the reader's language. The Space
// states microseconds since the epoch.
function sessionStamp(microseconds: number): string {
  return new Date(Math.floor(microseconds / 1_000)).toLocaleString(locale());
}

// The invitation link as a QR code, drawn from the code's own module grid. The
// SVG keeps the light ground and the quiet zone a scanner expects, and the
// modules stay crisp at any size.
function InvitationQr(props: { link: string }) {
  const code = createMemo(() => {
    const qr = qrcode(0, "M");
    qr.addData(props.link);
    qr.make();
    const count = qr.getModuleCount();
    // The quiet zone around the grid, in modules, keeps a camera's finder
    // pattern clear of the page behind the code.
    const quiet = 4;
    const modules: string[] = [];
    for (let row = 0; row < count; row += 1) {
      for (let col = 0; col < count; col += 1) {
        if (qr.isDark(row, col)) modules.push(`M${col + quiet} ${row + quiet}h1v1h-1z`);
      }
    }
    return { size: count + quiet * 2, path: modules.join("") };
  });
  return (
    <svg
      class="invite__qr"
      role="img"
      aria-label={t("settings.people.qr")}
      viewBox={`0 0 ${code().size} ${code().size}`}
      width="200"
      height="200"
      shape-rendering="crispEdges"
    >
      <rect class="invite__qr-ground" width={code().size} height={code().size} />
      <path class="invite__qr-modules" d={code().path} />
    </svg>
  );
}

// Where a Model comes from, which is the base URL of its Provider.
function baseUrlOf(providers: Provider[], model: Model): string {
  return providers.find((known) => known.id === model.provider)?.base_url ?? "";
}

// Who may use a Vault entry: every Bot of this Space, or the ones the User
// chose. A chosen Bot the Space no longer names keeps its identifier, so the row
// never silently says fewer Bots than the entry allows.
function vaultBotsLabel(bots: VaultBots, known: Bot[]): string {
  if (bots === "all") return t("settings.vault.bots.all");
  const names = bots.chosen.map((id) => known.find((bot) => bot.id === id)?.name ?? id);
  return t("settings.vault.bots.chosen", { names: names.join(", ") });
}

// The Vault entry with one of its editors open, and which editor it is. One
// entry at a time: saving or cancelling closes it.
interface VaultEditor {
  entry: string;
  form: "edit" | "replace";
}

// When one Vault entry last reached a Bot, in the reader's language. A Space
// written before the field answers no last use, and the row says nothing rather
// than claiming the entry was never used; a Bot that no longer exists leaves the
// time without a name.
function vaultLastUsedLabel(lastUsed: VaultEntry["last_used"]): string | null {
  if (lastUsed === undefined) return null;
  if (lastUsed === null) return t("settings.vault.neverUsed");
  const time = `${dayLabel(lastUsed.at, locale())} · ${timeOfDay(lastUsed.at)}`;
  return lastUsed.bot_name === null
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
  onRemove: () => void;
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
  // The editor that was open when the draft was last built, so opening another
  // editor (or reopening this one) starts from the entry again.
  // The editor and entry the draft was built for. A last-use update keeps the
  // same entry id, so the draft survives; a row that now shows another entry
  // rebuilds from that entry instead of carrying a draft onto it.
  let opened: { form: VaultEditor["form"]; entry: string } | null = null;

  createEffect(
    () => ({ form: form(), entry: entry(), id: entry().entry }),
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
      if (draft.form === "replace") return;
      setLabel(draft.entry.label);
      setHint(draft.entry.hint);
      setEveryBot(draft.entry.bots === "all");
      setChosen(
        draft.entry.bots === "all" ? props.bots.map((bot) => bot.id) : [...draft.entry.bots.chosen],
      );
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
    if (labelText() !== entry().label.trim()) input.label = labelText();
    if (hintText() !== entry().hint.trim()) input.hint = hintText();
    if (!sameVaultBots(nextBots(), entry().bots)) input.bots = nextBots();
    return input;
  };
  const canSave = () => {
    const input = changed();
    return (
      !props.busy &&
      labelText() !== "" &&
      hintText() !== "" &&
      (input.label !== undefined || input.hint !== undefined || input.bots !== undefined)
    );
  };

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
          class="btn btn--quiet"
          type="button"
          aria-expanded={form() === "replace" ? "true" : "false"}
          disabled={props.busy}
          onClick={() => (form() === "replace" ? props.onClose() : props.onOpen("replace"))}
        >
          <Icon name="key" size="sm" />
          {t("settings.vault.replace")}
        </button>
        <button
          class={`btn ${props.armed ? "btn--danger" : "btn--quiet"}`}
          type="button"
          disabled={props.busy}
          onClick={props.onRemove}
        >
          <Icon name="trash" size="sm" />
          {props.armed ? t("settings.vault.remove.armed") : t("common.remove")}
        </button>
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

// What a Computer is called in the User's words.
function kindOf(computer: Computer): string {
  return computer.kind === "local" ? t("chat.localComputer") : t("chat.hostedComputer");
}

// Who may use a Computer, in the User's words.
function sharingOf(computer: Computer): string {
  return computer.sharing === "exclusive"
    ? t("computer.sharing.exclusive")
    : t("computer.sharing.shared");
}

// What a Computer is doing now: a Desktop has a worker phase, and a Computer
// without a screen keeps the online/offline word.
function stateOf(computer: Computer): string {
  if (computer.screen) {
    if (computer.starting) return t("computer.state.starting");
    if (computer.asleep) return t("computer.state.asleep");
    return t("computer.state.awake");
  }
  return computer.online ? t("chat.online") : t("chat.offline");
}

// One level of a Model's thinking mapping in the editor: whether the Model
// offers it, and the value it sends. The two are separate: an offered level
// with an empty value sends no reasoning control, while a level that is not
// offered is removed from the mapping.
interface ThinkingRow {
  offered: boolean;
  api: string;
}

// A draft that offers nothing: what a Model without a mapping starts from.
function emptyThinkingRows(): Record<string, ThinkingRow> {
  const rows: Record<string, ThinkingRow> = {};
  for (const level of LEVELS) rows[level] = { offered: false, api: "" };
  return rows;
}

// The draft a mapped Model starts from: every level off, then the levels the
// Model offers with the values it sends.
function thinkingRows(thinking: NonNullable<Model["thinking"]>): Record<string, ThinkingRow> {
  const rows = emptyThinkingRows();
  for (const option of thinking.levels) {
    rows[option.level] = {
      offered: true,
      api: option.api === null ? "" : String(option.api),
    };
  }
  return rows;
}

// One Model, with what it can do and the offer to make it the default. A Model
// that cannot call tools cannot answer a Chat, so the Space refuses it as the
// default, and the page says so rather than offering a change that fails.
//
// A manual Provider's Model may state a thinking mapping, and an Admin edits it
// here. A current Space answers `thinking: null` for a Model without one (a
// freshly onboarded Provider names no capabilities): the editor opens empty,
// and saving a mapping is what makes the Model think. A Space written before
// the field omits `thinking` entirely; that reader cannot tell a mapping from a
// guess, so it offers no editor. A catalog vendor's Model keeps the values its
// catalog entry derives, so no editor is offered for it either.
function ModelRow(props: {
  model: Model;
  baseUrl: string;
  admin: boolean;
  busy: boolean;
  manual: boolean;
  onDefault: (model: string) => void;
  onThinking: (
    model: string,
    levels: { level: ThinkingLevel; api: string | null }[] | null,
  ) => Promise<boolean>;
}) {
  const model = () => props.model;
  // A current Space always sends `thinking` (null for a Model without a
  // mapping); an older Space omits it, and its omission is the only sign that
  // this client cannot edit the Model's thinking.
  const knownThinking = () => model() as Model & { thinking?: Model["thinking"] };
  const hasThinkingField = () => "thinking" in knownThinking();
  const mapped = () => hasThinkingField() && knownThinking().thinking != null;
  const [open, setOpen] = createSignal(false);
  const [saved, setSaved] = createSignal(false);
  // The editor starts from what the Model sends now, or empty when it sends
  // null. The draft is derived in the effect's compute function, because a
  // signal initializer must not read the Model's signal.
  const [rows, setRows] = createSignal<Record<string, ThinkingRow> | null>(null);
  createEffect(
    () => {
      const known = knownThinking();
      if (!("thinking" in known)) return null;
      const thinking = known.thinking;
      return thinking == null ? emptyThinkingRows() : thinkingRows(thinking);
    },
    (draft) => {
      setRows(draft);
    },
  );
  const row = (level: ThinkingLevel): ThinkingRow => rows()?.[level] ?? { offered: false, api: "" };
  // A mapping needs a level other than off to make a Model a thinking Model.
  const canSave = () => LEVELS.some((level) => level !== "off" && row(level).offered);

  function setRow(level: ThinkingLevel, next: ThinkingRow) {
    setRows({ ...rows(), [level]: next });
    setSaved(false);
  }

  async function saveThinking() {
    if (props.busy || !canSave()) return;
    const levels = LEVELS.filter((level) => row(level).offered).map((level) => {
      const value = row(level).api.trim();
      return { level, api: level === "off" || value === "" ? null : value };
    });
    if (await props.onThinking(model().id, levels)) setSaved(true);
  }

  async function resetThinking() {
    if (props.busy) return;
    if (await props.onThinking(model().id, null)) setSaved(true);
  }

  return (
    <div class="row row--model">
      <span class="row__text">
        <span class="row__name mono">{model().name}</span>
        <span class="row__meta">{props.baseUrl}</span>
        <span class="chips">
          <span class="chip">{t("bot.model.context", { limit: model().context_limit })}</span>
          <span class="chip">{t("bot.model.output", { limit: model().max_output })}</span>
          <span class="chip">
            {model().reads_images ? t("bot.model.readsImages") : t("bot.model.noImages")}
          </span>
          <span class="chip">
            {model().tools ? t("bot.model.callsTools") : t("bot.model.noTools")}
          </span>
          <Show when={model().is_default}>
            <span class="chip chip--default">{t("settings.models.default")}</span>
          </Show>
        </span>
      </span>
      <Show when={props.admin && !model().is_default}>
        <button
          class="btn btn--quiet"
          type="button"
          disabled={props.busy || !model().tools}
          title={model().tools ? undefined : t("settings.models.setDefault.noTools")}
          onClick={() => props.onDefault(model().id)}
        >
          {t("settings.models.setDefault")}
        </button>
      </Show>
      <Show when={props.admin && props.manual && hasThinkingField()}>
        <button
          class="link-btn"
          type="button"
          aria-expanded={open() ? "true" : "false"}
          onClick={() => setOpen((shown) => !shown)}
        >
          <Icon name={open() ? "chevron-up" : "chevron-down"} size="sm" />
          {t("settings.models.thinking")}
        </button>
      </Show>
      <Show when={open()}>
        <div class="model-thinking">
          <span class="field__hint">{t("settings.models.thinking.hint")}</span>
          <div class="model-thinking__rows">
            <For each={LEVELS}>
              {(level) => (
                <div class="model-thinking__row">
                  <label class="check">
                    <input
                      type="checkbox"
                      name={`thinking_offered_${level}`}
                      checked={row(level).offered}
                      disabled={props.busy}
                      onChange={(event) =>
                        setRow(level, { ...row(level), offered: event.currentTarget.checked })
                      }
                    />
                    <span>{t(`level.${level}`)}</span>
                  </label>
                  <input
                    class="input mono"
                    name={`thinking_api_${level}`}
                    value={level === "off" ? t("settings.models.thinking.off") : row(level).api}
                    placeholder={t("settings.models.thinking.value")}
                    aria-label={t("settings.models.thinking.valueFor", {
                      level: t(`level.${level}`),
                    })}
                    disabled={props.busy || level === "off" || !row(level).offered}
                    onInput={(event) =>
                      setRow(level, { ...row(level), api: event.currentTarget.value })
                    }
                  />
                </div>
              )}
            </For>
          </div>
          <div class="panel__foot panel__foot--end">
            <Show when={mapped()}>
              <button
                class="btn btn--quiet"
                type="button"
                disabled={props.busy}
                onClick={() => void resetThinking()}
              >
                {t("settings.models.thinking.reset")}
              </button>
            </Show>
            <button
              class="btn btn--primary"
              type="button"
              disabled={props.busy || !canSave()}
              onClick={() => void saveThinking()}
            >
              {t("common.save")}
            </button>
          </div>
          <Show when={saved()}>
            <span class="field__hint">{t("settings.models.thinking.done")}</span>
          </Show>
        </div>
      </Show>
    </div>
  );
}

// The protocol a connection names, in the Admin's words.
function protocolLabel(protocol: string): string {
  const key = PROTOCOL_LABEL[protocol];
  return key === undefined ? protocol : t(key);
}

// When the cache was last written, in the reader's language.
function stamp(seconds: number | null): string {
  if (seconds === null) return t("settings.catalog.never");
  return dayLabel(new Date(seconds * 1_000).toISOString(), locale());
}

export default function SettingsDialog(props: SettingsDialogProps) {
  const [vendor, setVendor] = createSignal("");
  const [apiKey, setApiKey] = createSignal("");
  const [baseUrl, setBaseUrl] = createSignal("");
  // An empty choice keeps the catalog's preset: an override travels only when
  // the Admin opens Advanced and fills it.
  const [protocol, setProtocol] = createSignal<string>("");
  const [thinking, setThinking] = createSignal<string>("");
  const [advanced, setAdvanced] = createSignal(false);
  // What the last accepted change did, so a quiet write still answers.
  const [note, setNote] = createSignal<string | null>(null);
  // The invitation this page last made, with the secret it showed. The Space
  // answers a create once, so the page keeps the link only until a reload or
  // the next create, which replaces it.
  const [created, setCreated] = createSignal<CreatedInvitation | null>(null);
  const [copied, setCopied] = createSignal(false);
  // The invitation whose revoke the Owner or an Admin armed with a first press,
  // and the User a transfer was armed for. Deleting and transferring change who
  // the Space is, so both ask twice.
  const [armedRevoke, setArmedRevoke] = createSignal<string | null>(null);
  const [armedTransfer, setArmedTransfer] = createSignal<string | null>(null);
  // The Vault entry the User armed with a first press. Removing one discards the
  // value the Bot may use, so it asks twice.
  const [armedVaultRemove, setArmedVaultRemove] = createSignal<string | null>(null);
  // The Vault entry whose editor is open, and which form it holds. The section
  // holds one editor at a time.
  const [vaultEditor, setVaultEditor] = createSignal<VaultEditor | null>(null);

  // A refused connect says what the form needs instead of leaving a primary
  // button disabled, which reads as broken.
  const [connectError, setConnectError] = createSignal<string | null>(null);
  const connectable = () => props.vendors.filter((known) => known.selectable);
  // The Models each Provider offers, in the Providers' own order, so a Provider
  // that offers none still says so where its Models would be. A Model whose
  // Provider the list does not name keeps its own place, so no Model is lost.
  const modelGroups = () => {
    const named = new Set(props.providers.map((known) => known.id));
    const groups = props.providers.map((provider) => ({
      label: provider.base_url,
      models: props.models.filter((model) => model.provider === provider.id),
    }));
    const rest = props.models.filter((model) => !named.has(model.provider));
    return rest.length === 0 ? groups : [...groups, { label: "", models: rest }];
  };

  async function connect() {
    if (props.busy || !props.account.is_admin) return;
    if (vendor() === "" || apiKey() === "") {
      setConnectError(t("settings.providers.connect.required"));
      return;
    }
    setConnectError(null);
    setNote(null);
    // An override travels only when the Admin opened Advanced and filled it.
    // The catalog's own preset stands otherwise, so a key never reaches a base
    // URL the Admin did not ask for.
    const done = await props.onConnect({
      vendor: vendor(),
      apiKey: apiKey(),
      baseUrl: advanced() && baseUrl().trim() !== "" ? baseUrl().trim() : null,
      protocol: advanced() && protocol() !== "" ? protocol() : null,
      thinking: advanced() && thinking() !== "" ? (thinking() as ThinkingLevel) : null,
    });
    // The key is never shown again, so the form starts over either way.
    setConnectError(null);
    setApiKey("");
    setBaseUrl("");
    if (done) setNote(t("settings.providers.refreshed"));
  }

  async function refresh(provider: string) {
    if (props.busy) return;
    setNote(null);
    if (await props.onRefresh(provider)) setNote(t("settings.providers.refreshed"));
  }

  async function makeDefault(model: string) {
    if (props.busy) return;
    setNote(null);
    if (await props.onDefault(model)) setNote(t("settings.models.setDefault.done"));
  }

  async function saveThinking(
    model: string,
    levels: { level: ThinkingLevel; api: string | null }[] | null,
  ): Promise<boolean> {
    if (props.busy) return false;
    setNote(null);
    const done = await props.onThinking(model, levels);
    if (done) setNote(t("settings.models.thinking.done"));
    return done;
  }

  async function catalog() {
    if (props.busy) return;
    setNote(null);
    if (await props.onCatalog()) setNote(t("settings.catalog.updated"));
  }

  async function approveDevice() {
    if (props.busy || deviceCode().trim() === "") return;
    setNote(null);
    if (await props.onApproveDevice(deviceCode().trim())) {
      setDeviceCode("");
      setNote(t("settings.devices.approved"));
    }
  }

  // What the signed-in account may do here: the Space Owner and the Admins make
  // and revoke invitations, and only the Space Owner changes a role or
  // transfers the Space.
  const administers = () => props.account.is_admin;
  const owns = () => props.account.role === "owner";
  // The switch shows the value the Admin just chose while the write is on its
  // way: a switch that snapped back would say the press did nothing. When the
  // answer lands, the Space's value is the one it shows again.
  const [welcomeWanted, setWelcomeWanted] = createSignal<boolean | null>(null);
  const welcomeOn = () => welcomeWanted() ?? props.welcomeBot;
  async function chooseWelcomeBot(value: boolean) {
    setWelcomeWanted(value);
    await props.onWelcomeBot(value);
    setWelcomeWanted(null);
  }
  // The one-time link the page last created. A second create replaces it, a
  // reload forgets it, and a revoke or a used invitation takes it away: the
  // link only lives while it is the pending invitation.
  const createdLink = () => {
    const answer = created();
    if (answer === null || typeof answer.secret !== "string") return null;
    if (props.invitation?.id !== answer.invitation.id) return null;
    return `${location.origin}/invite#${answer.secret}`;
  };
  // A Local Space's link reaches only the devices that can reach this machine.
  const localReach = () => reachesOnlyLocally(location.hostname);
  // When the pending invitation stops working, in the reader's words. An
  // invitation lasts a week, so the day and the time are enough.
  const expiry = (invitation: Invitation) =>
    `${dayLabel(invitation.expires_at, locale())} · ${timeOfDay(invitation.expires_at)}`;

  async function invite() {
    if (props.busy) return;
    // A second create replaces the first answer, so the link it showed leaves
    // with it.
    setCreated(null);
    setCopied(false);
    setNote(null);
    const answer = await props.onInvite();
    if (answer === null) return;
    if (typeof answer.secret !== "string") {
      // The Space answered from a recorded command, which keeps no secret; a
      // new link is the only way to show one.
      setNote(t("settings.people.invite.again"));
      return;
    }
    setCreated(answer);
  }

  async function copy() {
    const link = createdLink();
    if (link === null) return;
    try {
      await navigator.clipboard.writeText(link);
      setCopied(true);
    } catch {
      // A browser that refuses the clipboard still shows the link; the reader
      // selects it from the field.
      setNote(t("settings.people.copy.failed"));
    }
  }

  async function revoke(invitation: string) {
    if (props.busy) return;
    if (armedRevoke() !== invitation) {
      setArmedRevoke(invitation);
      return;
    }
    setArmedRevoke(null);
    setNote(null);
    if (await props.onRevokeInvitation(invitation)) setNote(t("settings.people.revoke.done"));
  }

  async function removeVault(entry: string) {
    if (props.busy) return;
    if (armedVaultRemove() !== entry) {
      setArmedVaultRemove(entry);
      return;
    }
    setArmedVaultRemove(null);
    setNote(null);
    if (await props.onVaultRemove(entry)) setNote(t("settings.vault.remove.done"));
  }

  // Opens one entry's editor, closing whatever editor was open. The removal a
  // first press armed is disarmed, so the row does not ask for two answers.
  function openVaultEditor(entry: string, form: VaultEditor["form"]) {
    setNote(null);
    setArmedVaultRemove(null);
    setVaultEditor({ entry, form });
  }

  function closeVaultEditor() {
    setVaultEditor(null);
  }

  // A finished write closes its editor and answers with the dialog note.
  function noteVaultWrite(note: MessageKey) {
    setVaultEditor(null);
    setNote(t(note));
  }

  async function changeRole(user: User, role: "admin" | "member") {
    if (props.busy) return;
    setNote(null);
    if (await props.onSetRole(user.id, role)) setNote(t("settings.people.role.done"));
  }

  async function transfer(user: User) {
    if (props.busy) return;
    if (armedTransfer() !== user.id) {
      setArmedTransfer(user.id);
      return;
    }
    setArmedTransfer(null);
    setNote(null);
    if (await props.onTransfer(user.id)) setNote(t("settings.people.transfer.done"));
  }

  // What one section is called, in the User's words.
  function titleOf(section: SettingsSection): string {
    return t(`settings.section.${section}`);
  }

  // The sections this User may open. A User who is neither the Space Owner nor
  // an Admin sees no Invitations section: that list belongs to the accounts
  // that manage invitations.
  const sections = () =>
    SETTINGS_SECTIONS.filter((entry) => entry.section !== "invitations" || administers());

  // The section the pane shows. A page that has not chosen one yet shows the
  // first section, which is where its list starts. A section this User may not
  // read — a remembered Invitations choice after a role change, or a step an
  // older client wrote — falls back to that first section rather than leaving
  // the pane empty.
  const shown = (): SettingsSection => {
    const chosen = props.section;
    if (chosen !== null && sections().some((entry) => entry.section === chosen)) {
      return chosen;
    }
    return "providers";
  };
  // The section the list marks as the one open. A narrow viewport starts on the
  // list, where no section is open yet.
  const active = (): SettingsSection | null =>
    props.section === null ? (props.mobile ? null : "providers") : shown();

  // The Computers the browser client lists here: every User has one built-in
  // Space Computer, which has no control in this list.
  const managed = createMemo(() => props.computers.filter((computer) => !computer.space));

  // The dialog holds the keyboard while it is open, and opening it puts focus
  // on Close, so a keyboard reader can leave the way they arrived.
  let panel: HTMLDivElement | undefined;
  let closeButton: HTMLButtonElement | undefined;
  onCleanup(holdFocusIn({ panel: () => panel, fallback: () => closeButton }));
  onSettled(() => closeButton?.focus());

  // The Bots that work on one Computer, and what each of them may write. A
  // Local Computer's access belongs to its Bots, so this is where the summary
  // lives; the Bot's own page is where it changes.
  const botsOn = (computer: Computer) => props.bots.filter((bot) => bot.computer === computer.id);
  // A Computer whose daemon serves no fence runs the Bot's shell with the
  // machine user's own rights: the folders the Bot names are ones the daemon
  // would have to honor, and this one honors none of them. So the summary says
  // what the shell really runs as instead of a fence that is not there. A
  // Computer that has not answered says nothing about its machine yet, so the
  // summary asks for its word rather than guessing either way.
  const accessOf = (bot: Bot, computer: Computer | undefined): string => {
    if (computer && computer.sandboxed === false) {
      return t("settings.computers.access.machine");
    }
    if (computer && computer.sandboxed == null) {
      return t("settings.computers.access.unknown");
    }
    return bot.full_access
      ? t("settings.computers.access.full")
      : bot.grants.length === 0
        ? t("settings.computers.access.none")
        : t("settings.computers.access.folders", { count: bot.grants.length });
  };

  // The Computer whose reset the Admin armed with a first press. Clearing a
  // Workspace deletes its files, so it asks twice wherever it is asked from.
  const [armedReset, setArmedReset] = createSignal<string | null>(null);
  // Deleting a Desktop removes its worker and files, so it asks twice too.
  const [armedDesktopDelete, setArmedDesktopDelete] = createSignal<string | null>(null);
  // The Desktop whose name the row edits, and the draft it holds.
  const [renaming, setRenaming] = createSignal<string | null>(null);
  const [renameDraft, setRenameDraft] = createSignal("");
  // The Desktop quotas an Admin is changing. Values stay text until Save, so
  // an empty field is not read as a zero.
  const [editingQuotas, setEditingQuotas] = createSignal(false);
  const [quotaUserDraft, setQuotaUserDraft] = createSignal("1");
  const [quotaSpaceDraft, setQuotaSpaceDraft] = createSignal("1");
  // The managed Computer whose Stop the Admin armed with a first press.
  const [armedAdminStop, setArmedAdminStop] = createSignal<string | null>(null);
  // The Hosted Computer the User is naming, and who may use it. It starts
  // exclusive, like the CLI's default, and can be made shared in the list.
  const [computerName, setComputerName] = createSignal("");
  const [computerSharing, setComputerSharing] = createSignal<Computer["sharing"]>("exclusive");
  // The code a machine on another machine showed. It is entered on any
  // signed-in client, which approves and records that machine.
  const [pairingCode, setPairingCode] = createSignal("");
  // Revoking access disconnects a machine, so it asks twice.
  const [armedComputerRevoke, setArmedComputerRevoke] = createSignal<string | null>(null);
  // The code a terminal without a session shows.
  const [deviceCode, setDeviceCode] = createSignal("");
  // The Account panel: whether the way to end every session is armed by a first
  // press, and the password form the User types into. A change shows its own
  // error and its own note, because a refused password is not another panel's
  // business.
  const [armedSignOutEverywhere, setArmedSignOutEverywhere] = createSignal(false);
  const [currentPassword, setCurrentPassword] = createSignal("");
  const [newPassword, setNewPassword] = createSignal("");
  const [againPassword, setAgainPassword] = createSignal("");
  const [passwordError, setPasswordError] = createSignal<string | null>(null);
  const [passwordChanged, setPasswordChanged] = createSignal(false);

  async function createComputer() {
    const name = computerName().trim();
    if (name === "" || props.busy) return;
    setNote(null);
    if (await props.onCreate({ name, sharing: computerSharing() })) {
      setComputerName("");
      setComputerSharing("exclusive");
      setNote(t("settings.computers.create.done"));
    }
  }

  function beginRename(computer: Computer) {
    setRenaming(computer.id);
    setRenameDraft(computer.name);
  }

  function cancelRename() {
    setRenaming(null);
    setRenameDraft("");
  }

  async function saveRename() {
    const computer = renaming();
    const name = renameDraft().trim();
    if (computer === null || name === "" || props.busy) return;
    setNote(null);
    if (await props.onRename(computer, name)) {
      cancelRename();
      setNote(t("settings.computers.rename.done"));
    }
  }

  function beginQuotas() {
    setQuotaUserDraft(String(props.computersCapability.limit));
    setQuotaSpaceDraft(String(props.computersCapability.space_limit));
    setEditingQuotas(true);
  }

  function cancelQuotas() {
    setEditingQuotas(false);
  }

  const quotasValid = () => {
    const perUser = Number(quotaUserDraft());
    const perSpace = Number(quotaSpaceDraft());
    return (
      Number.isInteger(perUser) &&
      Number.isInteger(perSpace) &&
      perUser >= 1 &&
      perSpace >= 1 &&
      perUser <= perSpace
    );
  };

  async function saveQuotas() {
    if (!quotasValid() || props.busy) return;
    const perUser = Number(quotaUserDraft());
    const perSpace = Number(quotaSpaceDraft());
    setNote(null);
    if (await props.onSetDesktopQuotas(perUser, perSpace)) {
      setEditingQuotas(false);
      setNote(t("settings.computers.quotas.done"));
    }
  }

  function onQuotaKey(event: KeyboardEvent) {
    if (event.key === "Enter") {
      event.preventDefault();
      if (quotasValid()) void saveQuotas();
    } else if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      cancelQuotas();
    }
  }

  function adminComputerState(computer: AdminComputer): string {
    if (computer.starting) return t("computer.state.starting");
    if (computer.asleep) return t("computer.state.asleep");
    return t("computer.state.awake");
  }

  async function stopAdminComputer(computer: AdminComputer) {
    if (props.busy) return;
    if (armedAdminStop() !== computer.id) {
      setArmedAdminStop(computer.id);
      return;
    }
    setArmedAdminStop(null);
    setNote(null);
    if (await props.onStopAdminComputer(computer.id)) {
      setNote(t("settings.computers.admin.stop.done"));
    }
  }

  // An exclusive Computer refuses a second Bot, so making it shared is how its
  // owner lets another one use it.
  async function shareComputer(computer: string) {
    if (props.busy) return;
    setNote(null);
    if (await props.onShare(computer)) setNote(t("settings.computers.share.done"));
  }

  async function addComputer() {
    const code = pairingCode().trim();
    if (code === "" || props.busy) return;
    setNote(null);
    if (await props.onAdd(code)) {
      setPairingCode("");
      setNote(t("settings.computers.add.done"));
    }
  }

  async function revokeComputer(computer: string) {
    if (props.busy) return;
    if (armedComputerRevoke() !== computer) {
      setArmedComputerRevoke(computer);
      return;
    }
    setArmedComputerRevoke(null);
    setNote(null);
    if (await props.onRevoke(computer)) setNote(t("settings.computers.revoke.done"));
  }

  async function reset(computer: string) {
    if (props.busy) return;
    if (armedReset() !== computer) {
      setArmedReset(computer);
      return;
    }
    setArmedReset(null);
    if (await props.onReset(computer)) setNote(t("settings.computers.reset.done"));
  }

  async function deleteDesktop(computer: string) {
    if (props.busy) return;
    if (armedDesktopDelete() !== computer) {
      setArmedDesktopDelete(computer);
      return;
    }
    setArmedDesktopDelete(null);
    setNote(null);
    if (await props.onDelete(computer)) {
      setNote(t("settings.computers.desktop.delete.done"));
    }
  }

  // Ends another client's session. Signing in again brings it back, so the row
  // asks once.
  async function revokeSession(session: string) {
    if (props.busy) return;
    setNote(null);
    if (await props.onRevokeSession(session)) setNote(t("settings.account.session.signOut.done"));
  }

  // Ending every session is not reversible from this client, so it asks twice.
  async function signOutEverywhere() {
    if (props.busy) return;
    if (!armedSignOutEverywhere()) {
      setArmedSignOutEverywhere(true);
      return;
    }
    setArmedSignOutEverywhere(false);
    setNote(null);
    await props.onSignOutEverywhere();
  }

  function signOut() {
    if (props.busy) return;
    setNote(null);
    props.onSignOut();
  }

  // The new password is typed twice, and the two fields are compared here: a
  // mismatch is the form's own to say, not the Space's.
  async function changePassword() {
    if (props.busy) return;
    setPasswordError(null);
    setPasswordChanged(false);
    if (currentPassword() === "" || newPassword() === "") {
      setPasswordError(t("settings.account.password.empty"));
      return;
    }
    if (newPassword() !== againPassword()) {
      setPasswordError(t("settings.account.password.mismatch"));
      return;
    }
    setNote(null);
    if (await props.onChangePassword(currentPassword(), newPassword())) {
      setCurrentPassword("");
      setNewPassword("");
      setAgainPassword("");
      setPasswordChanged(true);
    }
  }

  return (
    <div class="dialog-layer">
      <div
        class="dialog settings"
        role="dialog"
        aria-modal="true"
        aria-labelledby="settings-title"
        ref={panel}
      >
        <header class="dialog__head">
          <h1 class="dialog__title" id="settings-title">
            {t("settings.title")}
          </h1>
          <button
            class="dialog__close"
            type="button"
            aria-label={t("settings.close")}
            onClick={props.onClose}
            ref={closeButton}
          >
            <Icon name="x" size="sm" />
          </button>
        </header>

        <Show when={props.error}>
          <div class="banner banner--error dialog__error" role="alert">
            <Icon name="alert" size="sm" />
            {props.error}
          </div>
        </Show>
        <Show when={note()}>
          <p class="dialog__note" role="status">
            {note()}
          </p>
        </Show>

        <div class="settings__body">
          <Show when={!props.mobile || props.section === null}>
            <nav class="settings__nav" aria-label={t("settings.sections")}>
              <For each={sections()}>
                {(entry) => (
                  <button
                    class={`settings__item${active() === entry.section ? " is-active" : ""}`}
                    type="button"
                    aria-current={active() === entry.section ? "page" : undefined}
                    onClick={() => {
                      props.onSection(entry.section);
                      if (props.mobile) {
                        queueMicrotask(() =>
                          panel?.querySelector<HTMLElement>(".settings__back")?.focus(),
                        );
                      }
                    }}
                  >
                    <Icon name={entry.icon} size="sm" />
                    <span class="settings__item-name">
                      {t(`settings.section.${entry.section}`)}
                    </span>
                  </button>
                )}
              </For>
            </nav>
          </Show>

          <Show when={!props.mobile || props.section !== null}>
            <section class="settings__pane" aria-label={titleOf(shown())}>
              <Show when={props.mobile}>
                <button
                  class="settings__back"
                  type="button"
                  aria-label={t("settings.back")}
                  onClick={() => {
                    props.onSection(null);
                    queueMicrotask(() =>
                      panel?.querySelector<HTMLElement>(".settings__item")?.focus(),
                    );
                  }}
                >
                  <Icon name="chevron-left" size="sm" />
                  {t("common.back")}
                </button>
              </Show>
              <Show when={shown() === "providers"}>
                <section class="settings-section">
                  <h2 class="settings-section__title">{t("settings.section.providers")}</h2>
                  <Show
                    when={props.providers.length > 0}
                    fallback={
                      <div class="side-empty">
                        <p class="side-empty__title">{t("settings.providers.empty.title")}</p>
                        <p class="side-empty__text">{t("settings.providers.empty.text")}</p>
                      </div>
                    }
                  >
                    <div class="rows">
                      <For each={props.providers}>
                        {(provider) => (
                          <div class="row">
                            <span class="row__text">
                              <span class="row__name mono">{provider.base_url}</span>
                              <span class="row__meta">
                                {provider.vendor
                                  ? `${provider.vendor} · ${protocolLabel(provider.protocol)}`
                                  : protocolLabel(provider.protocol)}
                              </span>
                            </span>
                            <Show when={props.account.is_admin}>
                              <button
                                class="btn btn--quiet"
                                type="button"
                                disabled={props.busy}
                                onClick={() => void refresh(provider.id)}
                              >
                                <Icon name="repeat" size="sm" />
                                {props.busy
                                  ? t("settings.providers.refreshing")
                                  : t("settings.providers.refresh")}
                              </button>
                            </Show>
                          </div>
                        )}
                      </For>
                    </div>
                  </Show>

                  <Show
                    when={props.account.is_admin}
                    fallback={<p class="panel__note">{t("settings.providers.adminOnly")}</p>}
                  >
                    <form
                      class="panel__form"
                      onSubmit={(event) => {
                        event.preventDefault();
                        void connect();
                      }}
                    >
                      <label class="field">
                        <span class="field__label">{t("settings.providers.vendor")}</span>
                        <select
                          class="input"
                          name="vendor"
                          value={vendor()}
                          onChange={(event) => {
                            setVendor(event.currentTarget.value);
                            // A key, a base URL, and an override belong to the vendor
                            // they were given for.
                            setApiKey("");
                            setBaseUrl("");
                            setProtocol("");
                            setThinking("");
                          }}
                        >
                          <option value="">{t("settings.providers.connect")}</option>
                          <For each={connectable()}>
                            {(known) => <option value={known.id}>{known.name}</option>}
                          </For>
                        </select>
                        <span class="field__hint">
                          {connectable().length === 0
                            ? t("settings.providers.vendor.empty")
                            : t("setup.provider.lede")}
                        </span>
                      </label>
                      <label class="field">
                        <span class="field__label">{t("setup.apiKey")}</span>
                        <input
                          class="input"
                          name="api_key"
                          type="password"
                          autocomplete="off"
                          value={apiKey()}
                          onInput={(event) => setApiKey(event.currentTarget.value)}
                        />
                        <span class="field__hint">{t("setup.apiKey.hint")}</span>
                      </label>

                      <button
                        class="link-btn"
                        type="button"
                        aria-expanded={advanced() ? "true" : "false"}
                        onClick={() => setAdvanced((open) => !open)}
                      >
                        <Icon name={advanced() ? "chevron-up" : "chevron-down"} size="sm" />
                        {t("setup.advanced")}
                      </button>
                      <Show when={advanced()}>
                        <div class="field-row">
                          <label class="field">
                            <span class="field__label">{t("settings.providers.baseUrl")}</span>
                            <input
                              class="input mono"
                              name="connect_base_url"
                              inputmode="url"
                              placeholder={
                                props.vendors.find((known) => known.id === vendor())?.api ?? ""
                              }
                              value={baseUrl()}
                              onInput={(event) => setBaseUrl(event.currentTarget.value)}
                            />
                          </label>
                          <label class="field">
                            <span class="field__label">{t("settings.providers.protocol")}</span>
                            <select
                              class="input"
                              name="connect_protocol"
                              value={protocol()}
                              onChange={(event) => setProtocol(event.currentTarget.value)}
                            >
                              <option value="">{t("settings.providers.protocol.default")}</option>
                              <For each={PROTOCOLS}>
                                {(known) => <option value={known}>{protocolLabel(known)}</option>}
                              </For>
                            </select>
                          </label>
                        </div>
                        <label class="field">
                          <span class="field__label">{t("settings.providers.thinking")}</span>
                          <select
                            class="input"
                            name="connect_thinking"
                            value={thinking()}
                            onChange={(event) => setThinking(event.currentTarget.value)}
                          >
                            <option value="">{t("bot.model.default")}</option>
                            <For each={LEVELS}>
                              {(level) => <option value={level}>{t(`level.${level}`)}</option>}
                            </For>
                          </select>
                        </label>
                      </Show>

                      <div class="panel__foot panel__foot--end">
                        <button class="btn btn--primary" type="submit" disabled={props.busy}>
                          {props.busy ? t("setup.connecting") : t("setup.connect")}
                          <Icon name="arrow-right" size="sm" />
                        </button>
                      </div>
                      <Show when={connectError()}>
                        <p class="field__hint field__hint--warn" role="alert">
                          {connectError()}
                        </p>
                      </Show>
                      <span class="field__hint">{t("setup.provider.note")}</span>
                    </form>
                  </Show>
                </section>
              </Show>

              <Show when={shown() === "models"}>
                <section class="settings-section">
                  <h2 class="settings-section__title">{t("settings.section.models")}</h2>
                  <p class="panel__note">{t("settings.models.hint")}</p>
                  <Show
                    when={modelGroups().length > 0}
                    fallback={
                      <div class="side-empty">
                        <p class="side-empty__title">{t("settings.models.empty.title")}</p>
                        <p class="side-empty__text">{t("settings.models.empty.text")}</p>
                      </div>
                    }
                  >
                    <div class="rows">
                      <For each={modelGroups()}>
                        {(group) => (
                          <>
                            <For each={group.models}>
                              {(model) => (
                                <ModelRow
                                  model={model}
                                  baseUrl={baseUrlOf(props.providers, model)}
                                  admin={props.account.is_admin}
                                  busy={props.busy}
                                  manual={
                                    props.providers.find((known) => known.id === model.provider)
                                      ?.vendor == null
                                  }
                                  onDefault={(id) => void makeDefault(id)}
                                  onThinking={(id, levels) => saveThinking(id, levels)}
                                />
                              )}
                            </For>
                            <Show when={group.models.length === 0}>
                              <div class="row">
                                <span class="row__text">
                                  <span class="row__name mono">{group.label}</span>
                                  <span class="row__meta">
                                    {t("settings.models.empty.provider")}
                                  </span>
                                </span>
                              </div>
                            </Show>
                          </>
                        )}
                      </For>
                    </div>
                  </Show>
                </section>
              </Show>

              <Show when={shown() === "catalog"}>
                <section class="settings-section">
                  <h2 class="settings-section__title">{t("settings.section.catalog")}</h2>
                  <p class="panel__note">{t("settings.catalog.hint")}</p>
                  <Show
                    when={props.catalog}
                    fallback={<p class="rows__empty">{t("common.loading")}</p>}
                  >
                    {(catalog) => (
                      <div class="detail-list">
                        <div class="detail-row">
                          <div class="detail-row__head">
                            <span class="detail-row__label">{t("settings.catalog.source")}</span>
                          </div>
                          <div class="detail-row__value mono">
                            {catalog().builtin ? t("settings.catalog.builtin") : catalog().source}
                          </div>
                        </div>
                        <div class="detail-row">
                          <div class="detail-row__head">
                            <span class="detail-row__label">{t("settings.catalog.fetchedAt")}</span>
                          </div>
                          <div class="detail-row__value">{stamp(catalog().fetched_at)}</div>
                        </div>
                        <div class="detail-row">
                          <div class="detail-row__head">
                            <span class="detail-row__label">{t("settings.catalog.checkedAt")}</span>
                          </div>
                          <div class="detail-row__value">{stamp(catalog().checked_at)}</div>
                        </div>
                        <div class="detail-row">
                          <div class="detail-row__head">
                            <span class="detail-row__label">
                              {t("settings.catalog.vendorCount")}
                            </span>
                          </div>
                          <div class="detail-row__value">{catalog().provider_count}</div>
                        </div>
                        <div class="detail-row">
                          <div class="detail-row__head">
                            <span class="detail-row__label">
                              {t("settings.catalog.modelCount")}
                            </span>
                          </div>
                          <div class="detail-row__value">{catalog().model_count}</div>
                        </div>
                        <div class="detail-row">
                          <div class="detail-row__head">
                            <span class="detail-row__label">{t("settings.catalog.freshness")}</span>
                          </div>
                          <div class="detail-row__value">
                            {catalog().stale
                              ? t("settings.catalog.stale")
                              : t("settings.catalog.fresh")}
                          </div>
                        </div>
                      </div>
                    )}
                  </Show>
                  <Show when={props.catalog?.builtin}>
                    <p class="panel__note">{t("settings.catalog.kept")}</p>
                  </Show>
                  <Show when={props.account.is_admin}>
                    <div class="bot-section__foot">
                      <button
                        class="btn btn--quiet"
                        type="button"
                        disabled={props.busy}
                        onClick={() => void catalog()}
                      >
                        <Icon name="repeat" size="sm" />
                        {props.busy
                          ? t("settings.catalog.refreshing")
                          : t("settings.catalog.refresh")}
                      </button>
                    </div>
                  </Show>
                </section>
              </Show>

              <Show when={shown() === "computers"}>
                <section class="settings-section">
                  <h2 class="settings-section__title">{t("settings.section.computers")}</h2>
                  <p class="panel__note">{t("settings.computers.hint")}</p>
                  {/* Every User has a built-in Space Computer, so the list says
                      why it is absent rather than leaving a reader to wonder. */}
                  <p class="panel__note">{t("settings.computers.space")}</p>
                  <Show
                    when={managed().length > 0}
                    fallback={
                      <div class="side-empty">
                        <p class="side-empty__title">{t("settings.computers.empty.title")}</p>
                        <p class="side-empty__text">
                          {t(
                            props.computersCapability.desktops
                              ? "settings.computers.empty.text"
                              : "settings.computers.empty.pair",
                          )}
                        </p>
                      </div>
                    }
                  >
                    <div class="rows computer-rows">
                      <For each={managed()}>
                        {(computer) => (
                          <div class="row">
                            <span class="row__text">
                              <Show
                                when={renaming() === computer.id}
                                fallback={<span class="row__name">{computer.name}</span>}
                              >
                                <label class="field">
                                  <span class="field__label">
                                    {t("settings.computers.rename.name")}
                                  </span>
                                  <input
                                    class="input"
                                    name="computer_rename"
                                    maxlength={64}
                                    value={renameDraft()}
                                    onInput={(event) => setRenameDraft(event.currentTarget.value)}
                                    onKeyDown={(event) => {
                                      if (event.key === "Enter") {
                                        event.preventDefault();
                                        void saveRename();
                                      } else if (event.key === "Escape") {
                                        event.preventDefault();
                                        event.stopPropagation();
                                        cancelRename();
                                      }
                                    }}
                                  />
                                </label>
                              </Show>
                              <span class="row__meta">
                                {kindOf(computer)} · {sharingOf(computer)} · {stateOf(computer)}
                              </span>
                              <span class="row__meta mono">{computer.workspace}</span>
                              <span class="chips">
                                <Show
                                  when={botsOn(computer).length > 0}
                                  fallback={
                                    <span class="chip">{t("settings.computers.bots.none")}</span>
                                  }
                                >
                                  <For each={botsOn(computer)}>
                                    {(bot) => (
                                      <Show
                                        when={computer.screen}
                                        fallback={
                                          <span class="chip">
                                            {bot.name} · {accessOf(bot, computer)}
                                          </span>
                                        }
                                      >
                                        <button
                                          class="chip chip--button"
                                          type="button"
                                          disabled={props.busy}
                                          aria-label={t("settings.computers.openDesktop", {
                                            name: bot.name,
                                          })}
                                          title={t("settings.computers.openDesktop", {
                                            name: bot.name,
                                          })}
                                          onClick={() => props.onOpenDesktop(bot.id)}
                                        >
                                          {bot.name} · {accessOf(bot, computer)}
                                        </button>
                                      </Show>
                                    )}
                                  </For>
                                </Show>
                              </span>
                            </span>
                            {/* A Desktop's owner names it in the row itself. */}
                            <Show
                              when={
                                computer.kind === "hosted" &&
                                !computer.space &&
                                renaming() !== computer.id
                              }
                            >
                              <button
                                class="btn btn--quiet"
                                type="button"
                                disabled={props.busy}
                                onClick={() => beginRename(computer)}
                              >
                                <Icon name="edit" size="sm" />
                                {t("settings.computers.rename")}
                              </button>
                            </Show>
                            <Show when={renaming() === computer.id}>
                              <button
                                class="btn btn--quiet"
                                type="button"
                                disabled={props.busy}
                                onClick={cancelRename}
                              >
                                {t("common.cancel")}
                              </button>
                              <button
                                class="btn btn--primary"
                                type="button"
                                disabled={props.busy || renameDraft().trim() === ""}
                                onClick={() => void saveRename()}
                              >
                                {t("common.save")}
                              </button>
                            </Show>
                            {/* An exclusive Computer takes one Bot, so its owner
                            makes it shared before another may use it. */}
                            <Show
                              when={computer.kind === "hosted" && computer.sharing === "exclusive"}
                            >
                              <button
                                class="btn btn--quiet"
                                type="button"
                                disabled={props.busy}
                                onClick={() => void shareComputer(computer.id)}
                              >
                                {t("settings.computers.share")}
                              </button>
                            </Show>
                            {/* Revoking access disconnects a machine; only a
                            Local Computer holds a credential to revoke. */}
                            <Show when={computer.kind === "local"}>
                              <button
                                class={`btn ${
                                  armedComputerRevoke() === computer.id
                                    ? "btn--danger"
                                    : "btn--quiet"
                                }`}
                                type="button"
                                disabled={props.busy}
                                onClick={() => void revokeComputer(computer.id)}
                              >
                                <Icon name="x" size="sm" />
                                {armedComputerRevoke() === computer.id
                                  ? t("settings.computers.revoke.armed", { name: computer.name })
                                  : t("settings.computers.revoke")}
                              </button>
                              <Show when={armedComputerRevoke() === computer.id}>
                                <span class="field__hint">
                                  {t("settings.computers.revoke.hint")}
                                </span>
                              </Show>
                            </Show>
                            {/* A Desktop wakes and sleeps explicitly; a Computer
                            without a screen has no worker to wake. */}
                            <Show when={computer.screen && computer.asleep}>
                              <button
                                class="btn btn--quiet"
                                type="button"
                                disabled={props.busy}
                                onClick={() => void props.onWake(computer.id)}
                              >
                                {t("settings.computers.desktop.wake")}
                              </button>
                            </Show>
                            <Show
                              when={
                                computer.screen &&
                                (computer.online || computer.starting) &&
                                !props.computersCapability.always_on
                              }
                            >
                              <button
                                class="btn btn--quiet"
                                type="button"
                                disabled={props.busy}
                                onClick={() => void props.onStop(computer.id)}
                              >
                                {t("settings.computers.desktop.stop")}
                              </button>
                            </Show>
                            {/* Deleting is allowed only for a Hosted Computer
                            with no Bot; the server checks the same rule. */}
                            <Show
                              when={
                                computer.kind === "hosted" &&
                                !computer.space &&
                                botsOn(computer).length === 0
                              }
                            >
                              <button
                                class={`btn ${
                                  armedDesktopDelete() === computer.id
                                    ? "btn--danger"
                                    : "btn--quiet"
                                }`}
                                type="button"
                                disabled={props.busy}
                                onClick={() => void deleteDesktop(computer.id)}
                              >
                                <Icon name="trash" size="sm" />
                                {armedDesktopDelete() === computer.id
                                  ? t("settings.computers.desktop.delete.armed", {
                                      name: computer.name,
                                    })
                                  : t("settings.computers.desktop.delete")}
                              </button>
                              <Show when={armedDesktopDelete() === computer.id}>
                                <span class="field__hint">
                                  {t("settings.computers.desktop.delete.hint")}
                                </span>
                              </Show>
                            </Show>
                            {/* A reset clears a Hosted Workspace's files, and only a
                            Hosted Computer can be reset. */}
                            <Show when={computer.kind === "hosted"}>
                              <button
                                class={`btn ${
                                  armedReset() === computer.id ? "btn--danger" : "btn--quiet"
                                }`}
                                type="button"
                                disabled={props.busy}
                                onClick={() => void reset(computer.id)}
                              >
                                <Icon name="repeat" size="sm" />
                                {armedReset() === computer.id
                                  ? t("bot.computer.reset.armed")
                                  : t("bot.computer.reset")}
                              </button>
                            </Show>
                          </div>
                        )}
                      </For>
                    </div>
                    <p class="panel__note">{t("bot.computer.reset.hint")}</p>
                  </Show>

                  <Show
                    when={props.computersCapability.desktops}
                    fallback={
                      <p class="panel__note">{t("settings.computers.desktop.unavailable")}</p>
                    }
                  >
                    <form
                      class="panel__form"
                      onSubmit={(event) => {
                        event.preventDefault();
                        void createComputer();
                      }}
                    >
                      <h3 class="panel__subtitle">{t("settings.computers.desktop.create")}</h3>
                      <div class="field-row">
                        <label class="field">
                          <span class="field__label">{t("settings.computers.create.name")}</span>
                          <input
                            class="input"
                            name="computer_name"
                            maxlength={64}
                            value={computerName()}
                            onInput={(event) => setComputerName(event.currentTarget.value)}
                          />
                        </label>
                        <label class="field">
                          <span class="field__label">{t("settings.computers.create.sharing")}</span>
                          <select
                            class="input"
                            name="computer_sharing"
                            value={computerSharing()}
                            onChange={(event) =>
                              setComputerSharing(event.currentTarget.value as Computer["sharing"])
                            }
                          >
                            <option value="shared">{t("computer.sharing.shared")}</option>
                            <option value="exclusive">{t("computer.sharing.exclusive")}</option>
                          </select>
                        </label>
                      </div>
                      <div class="panel__foot panel__foot--end">
                        <button
                          class="btn btn--primary"
                          type="submit"
                          disabled={
                            props.busy ||
                            computerName().trim() === "" ||
                            props.computersCapability.used >= props.computersCapability.limit
                          }
                        >
                          {props.busy
                            ? t("settings.computers.create.creating")
                            : t("settings.computers.create.action")}
                          <Icon name="arrow-right" size="sm" />
                        </button>
                      </div>
                      <span class="field__hint">
                        {t("settings.computers.desktop.quota", {
                          used: props.computersCapability.used,
                          limit: props.computersCapability.limit,
                        })}
                      </span>
                      <Show
                        when={props.computersCapability.used >= props.computersCapability.limit}
                      >
                        <span class="field__hint">{t("settings.computers.desktop.full")}</span>
                      </Show>
                      <span class="field__hint">{t("settings.computers.create.hint")}</span>
                    </form>
                  </Show>

                  <Show when={props.computersCapability.desktops && administers()}>
                    <div class="panel__form">
                      <h3 class="panel__subtitle">{t("settings.computers.quotas.title")}</h3>
                      <Show
                        when={editingQuotas()}
                        fallback={
                          <>
                            <p class="panel__note">
                              {t("settings.computers.quotas.summary", {
                                per_user: props.computersCapability.limit,
                                per_space: props.computersCapability.space_limit,
                              })}
                            </p>
                            <div class="panel__foot panel__foot--end">
                              <button class="btn" type="button" onClick={beginQuotas}>
                                {t("settings.computers.quotas.change")}
                              </button>
                            </div>
                          </>
                        }
                      >
                        <div class="field-row">
                          <label class="field">
                            <span class="field__label">
                              {t("settings.computers.quotas.perUser")}
                            </span>
                            <input
                              class="input"
                              type="number"
                              min={1}
                              step={1}
                              name="desktop_quotas_per_user"
                              value={quotaUserDraft()}
                              onInput={(event) => setQuotaUserDraft(event.currentTarget.value)}
                              onKeyDown={onQuotaKey}
                            />
                          </label>
                          <label class="field">
                            <span class="field__label">
                              {t("settings.computers.quotas.perSpace")}
                            </span>
                            <input
                              class="input"
                              type="number"
                              min={1}
                              step={1}
                              name="desktop_quotas_per_space"
                              value={quotaSpaceDraft()}
                              onInput={(event) => setQuotaSpaceDraft(event.currentTarget.value)}
                              onKeyDown={onQuotaKey}
                            />
                          </label>
                        </div>
                        <div class="panel__foot panel__foot--end">
                          <button class="btn" type="button" onClick={cancelQuotas}>
                            {t("common.cancel")}
                          </button>
                          <button
                            class="btn btn--primary"
                            type="button"
                            disabled={props.busy || !quotasValid()}
                            onClick={() => void saveQuotas()}
                          >
                            {t("common.save")}
                          </button>
                        </div>
                      </Show>
                    </div>
                  </Show>

                  <Show when={administers() && props.computersCapability.desktops}>
                    <div class="panel__form admin-computers">
                      <h3 class="panel__subtitle">{t("settings.computers.admin.title")}</h3>
                      <p class="panel__note">{t("settings.computers.admin.hint")}</p>
                      <Show
                        when={props.adminComputers.length > 0}
                        fallback={<p class="panel__note">{t("settings.computers.admin.empty")}</p>}
                      >
                        <div class="rows">
                          <For each={props.adminComputers}>
                            {(computer) => (
                              <div class="row">
                                <span class="row__text">
                                  <span class="row__name">{computer.name}</span>
                                  <span class="chips">
                                    <span class="chip">
                                      {computer.space
                                        ? t("settings.computers.admin.space")
                                        : t("settings.computers.admin.hosted")}
                                    </span>
                                  </span>
                                  <span class="row__meta">
                                    {computer.owner_name} · {adminComputerState(computer)}
                                  </span>
                                  <span class="row__meta">
                                    {computer.bots.length === 0
                                      ? t("settings.computers.admin.noBots")
                                      : computer.bots.map((bot) => bot.name).join(", ")}
                                  </span>
                                </span>
                                <div class="row__actions">
                                  <Show
                                    when={
                                      !props.computersCapability.always_on &&
                                      (computer.online || computer.starting)
                                    }
                                  >
                                    <button
                                      class="btn"
                                      type="button"
                                      disabled={props.busy}
                                      onClick={() => void stopAdminComputer(computer)}
                                    >
                                      {armedAdminStop() === computer.id
                                        ? t("settings.computers.admin.stopArmed")
                                        : t("settings.computers.admin.stop")}
                                    </button>
                                  </Show>
                                </div>
                              </div>
                            )}
                          </For>
                        </div>
                      </Show>
                      <Show when={props.computersCapability.always_on}>
                        <p class="panel__note">{t("settings.computers.admin.alwaysOn")}</p>
                      </Show>
                    </div>
                  </Show>

                  <form
                    class="panel__form"
                    onSubmit={(event) => {
                      event.preventDefault();
                      void addComputer();
                    }}
                  >
                    <h3 class="panel__subtitle">{t("settings.computers.add.title")}</h3>
                    <p class="panel__note">{t("settings.computers.add.hint")}</p>
                    <div class="field-row">
                      <label class="field">
                        <span class="field__label">{t("settings.computers.add.code")}</span>
                        <input
                          class="input mono"
                          name="pairing_code"
                          autocomplete="off"
                          spellcheck={false}
                          maxlength={16}
                          placeholder={t("settings.computers.add.placeholder")}
                          value={pairingCode()}
                          onInput={(event) => setPairingCode(event.currentTarget.value)}
                        />
                      </label>
                    </div>
                    <div class="panel__foot panel__foot--end">
                      <button
                        class="btn btn--primary"
                        type="submit"
                        disabled={props.busy || pairingCode().trim() === ""}
                      >
                        {props.busy
                          ? t("settings.computers.add.adding")
                          : t("settings.computers.add.action")}
                        <Icon name="arrow-right" size="sm" />
                      </button>
                    </div>
                  </form>
                </section>
              </Show>

              <Show when={shown() === "vault"}>
                <section class="settings-section">
                  <h2 class="settings-section__title">{t("settings.section.vault")}</h2>
                  <p class="panel__note">{t("settings.vault.hint")}</p>
                  <Show
                    when={props.vault.length > 0}
                    fallback={
                      <div class="side-empty">
                        <p class="side-empty__title">{t("settings.vault.empty.title")}</p>
                        <p class="side-empty__text">{t("settings.vault.empty.text")}</p>
                      </div>
                    }
                  >
                    <div class="rows">
                      {/* keyed={false} rather than the default keyed list: a
                          last-use update replaces the entry object, and the row
                          must keep the draft its editor holds. */}
                      <For each={props.vault} keyed={false}>
                        {(entry) => (
                          <VaultRow
                            entry={entry()}
                            bots={props.bots}
                            busy={props.busy}
                            armed={armedVaultRemove() === entry().entry}
                            editor={vaultEditor()}
                            error={props.error}
                            onOpen={(form) => openVaultEditor(entry().entry, form)}
                            onClose={closeVaultEditor}
                            onRemove={() => void removeVault(entry().entry)}
                            onUpdate={(input) => props.onVaultUpdate(input)}
                            onReplace={(target, value) => props.onVaultReplace(target, value)}
                            onDone={(note) => noteVaultWrite(note)}
                          />
                        )}
                      </For>
                    </div>
                  </Show>
                </section>
              </Show>

              <Show when={shown() === "devices"}>
                <section class="settings-section">
                  <h2 class="settings-section__title">{t("settings.section.devices")}</h2>
                  <p class="panel__note">{t("settings.devices.hint")}</p>
                  <form
                    class="panel__form"
                    onSubmit={(event) => {
                      event.preventDefault();
                      void approveDevice();
                    }}
                  >
                    <div class="field-row">
                      <label class="field">
                        <span class="field__label">{t("settings.devices.code")}</span>
                        <input
                          class="input mono"
                          name="device_code"
                          autocomplete="off"
                          spellcheck={false}
                          maxlength={16}
                          placeholder={t("settings.devices.placeholder")}
                          value={deviceCode()}
                          onInput={(event) => setDeviceCode(event.currentTarget.value)}
                        />
                      </label>
                    </div>
                    <div class="panel__foot panel__foot--end">
                      <button
                        class="btn btn--primary"
                        type="submit"
                        disabled={props.busy || deviceCode().trim() === ""}
                      >
                        {props.busy
                          ? t("settings.devices.approving")
                          : t("settings.devices.action")}
                        <Icon name="arrow-right" size="sm" />
                      </button>
                    </div>
                    <span class="field__hint">{t("settings.devices.warning")}</span>
                  </form>
                </section>
              </Show>

              <Show when={shown() === "members"}>
                <section class="settings-section">
                  <h2 class="settings-section__title">{t("settings.section.members")}</h2>
                  <Show when={administers()}>
                    <div class="field">
                      <label class="check">
                        <input
                          type="checkbox"
                          name="welcome_bot"
                          checked={welcomeOn()}
                          disabled={props.busy}
                          onChange={(event) => void chooseWelcomeBot(event.currentTarget.checked)}
                        />
                        <span>{t("settings.people.firstBot")}</span>
                      </label>
                      <p class="panel__note">{t("settings.people.firstBot.hint")}</p>
                    </div>
                  </Show>
                  <p class="panel__note">{t("settings.people.hint")}</p>
                  <Show
                    when={props.users.length > 0}
                    fallback={<p class="rows__empty">{t("common.loading")}</p>}
                  >
                    <div class="rows">
                      <For each={props.users}>
                        {(user) => (
                          <div class="row">
                            <span class="row__text">
                              <span class="row__name">
                                {user.display_name}
                                <Show when={user.id === props.account.id}>
                                  <span class="row__meta"> {t("settings.people.you")}</span>
                                </Show>
                              </span>
                              <span class="row__meta">{roleLabel(user.role)}</span>
                            </span>
                            {/* The Space Owner's role changes only by transfer, and
                            a User never changes its own: both controls stay off
                            the Owner's row and the reader's own. */}
                            <Show
                              when={owns() && user.role !== "owner" && user.id !== props.account.id}
                            >
                              <button
                                class="btn btn--quiet"
                                type="button"
                                disabled={props.busy}
                                onClick={() =>
                                  void changeRole(user, user.role === "admin" ? "member" : "admin")
                                }
                              >
                                {user.role === "admin"
                                  ? t("settings.people.role.makeMember")
                                  : t("settings.people.role.makeAdmin")}
                              </button>
                              <button
                                class={`btn ${
                                  armedTransfer() === user.id ? "btn--danger" : "btn--quiet"
                                }`}
                                type="button"
                                disabled={props.busy}
                                onClick={() => void transfer(user)}
                              >
                                <Icon name="arrow-right" size="sm" />
                                {armedTransfer() === user.id
                                  ? t("settings.people.transfer.armed", { name: user.display_name })
                                  : t("settings.people.transfer")}
                              </button>
                            </Show>
                          </div>
                        )}
                      </For>
                    </div>
                  </Show>
                </section>
              </Show>

              {/* Only the Space Owner and the Admins make and revoke invitations,
                  so no other User reads this section or its navigation row. */}
              <Show when={shown() === "invitations" && administers()}>
                <section class="settings-section">
                  <h2 class="settings-section__title">{t("settings.section.invitations")}</h2>
                  <p class="panel__note">{t("settings.invitations.hint")}</p>
                  <Show when={props.invitation}>
                    {(invitation) => (
                      <div class="row">
                        <span class="row__text">
                          <span class="row__name">{t("settings.people.pending")}</span>
                          <span class="row__meta">
                            {t("settings.people.pending.expires", {
                              time: expiry(invitation()),
                            })}
                          </span>
                        </span>
                        <button
                          class={`btn ${
                            armedRevoke() === invitation().id ? "btn--danger" : "btn--quiet"
                          }`}
                          type="button"
                          disabled={props.busy}
                          onClick={() => void revoke(invitation().id)}
                        >
                          <Icon name="trash" size="sm" />
                          {armedRevoke() === invitation().id
                            ? t("settings.people.revoke.armed")
                            : t("settings.people.revoke")}
                        </button>
                      </div>
                    )}
                  </Show>

                  {/* The one answer a create gives: the link, the way to copy it,
                  and the code a phone scans. It leaves on the next create or
                  on a reload. */}
                  <Show when={createdLink()}>
                    {(link) => (
                      <section class="invite" aria-label={t("settings.people.invite.link")}>
                        <div class="invite__details">
                          <div class="field">
                            <span class="field__label">{t("settings.people.invite.link")}</span>
                            {/* The whole link stays readable: it wraps rather
                            than scrolling out of view, and one press selects
                            it for a browser that refuses the clipboard. */}
                            <code class="invite__link mono">{link()}</code>
                          </div>
                          <p class="panel__note">{t("settings.people.invite.once")}</p>
                          <p class="panel__note">{t("settings.people.invite.member")}</p>
                          <Show when={localReach()}>
                            <p class="panel__note">{t("settings.people.invite.local")}</p>
                          </Show>
                          <div class="invite__actions">
                            <button
                              class="btn btn--primary"
                              type="button"
                              onClick={() => void copy()}
                            >
                              <Icon name="copy" size="sm" />
                              {copied() ? t("settings.people.copied") : t("settings.people.copy")}
                            </button>
                          </div>
                        </div>
                        <InvitationQr link={link()} />
                      </section>
                    )}
                  </Show>

                  <div class="panel__foot panel__foot--end">
                    <button
                      class="btn btn--primary"
                      type="button"
                      disabled={props.busy}
                      onClick={() => void invite()}
                    >
                      <Icon name="plus" size="sm" />
                      {props.busy
                        ? t("settings.people.invite.creating")
                        : t("settings.people.invite")}
                    </button>
                  </div>
                  <p class="panel__note">{t("settings.people.invite.hint")}</p>
                  <Show when={localReach()}>
                    <p class="panel__note">{t("settings.people.invite.local")}</p>
                  </Show>
                </section>
              </Show>

              <Show when={shown() === "account"}>
                <section class="settings-section">
                  <h2 class="settings-section__title">{t("settings.section.account")}</h2>
                  <p class="settings-section__meta">
                    {props.account.display_name} · {roleLabel(props.account.role)}
                  </p>
                  <p class="panel__note">{t("settings.account.hint")}</p>

                  <h3 class="panel__subtitle">{t("settings.account.sessions")}</h3>
                  <Show
                    when={props.sessions.length > 0}
                    fallback={<p class="rows__empty">{t("common.loading")}</p>}
                  >
                    <div class="rows">
                      <For each={props.sessions}>
                        {(session) => (
                          <div class="row">
                            <span class="row__text">
                              <span class="row__name">{sessionLabel(session)}</span>
                              <span class="row__meta">
                                {t("settings.account.session.signedIn", {
                                  time: sessionStamp(session.created_at),
                                })}
                              </span>
                              <span class="row__meta">
                                {t("settings.account.session.lastSeen", {
                                  time: sessionStamp(session.last_seen),
                                })}
                              </span>
                              <Show when={!session.current}>
                                <span class="row__meta">
                                  {t("settings.account.session.immediate")}
                                </span>
                              </Show>
                            </span>
                            <Show
                              when={session.current}
                              fallback={
                                <button
                                  class="btn btn--quiet"
                                  type="button"
                                  disabled={props.busy}
                                  onClick={() => void revokeSession(session.id)}
                                >
                                  {t("settings.account.session.signOut")}
                                </button>
                              }
                            >
                              <span class="chip chip--default">
                                {t("settings.account.session.current")}
                              </span>
                            </Show>
                          </div>
                        )}
                      </For>
                    </div>
                  </Show>

                  <p class="panel__note">{t("settings.account.signOut.client.hint")}</p>
                  <p class="panel__note">{t("settings.account.signOut.everywhere.hint")}</p>
                  <div class="panel__foot panel__foot--end">
                    <button
                      class="btn btn--quiet"
                      type="button"
                      disabled={props.busy}
                      onClick={() => signOut()}
                    >
                      {t("settings.account.signOut.client")}
                    </button>
                    <button
                      class={`btn ${armedSignOutEverywhere() ? "btn--danger" : "btn--quiet"}`}
                      type="button"
                      disabled={props.busy}
                      onClick={() => void signOutEverywhere()}
                    >
                      <Icon name="alert" size="sm" />
                      {armedSignOutEverywhere()
                        ? t("settings.account.signOut.everywhere.armed")
                        : t("settings.account.signOut.everywhere")}
                    </button>
                  </div>

                  <form
                    class="panel__form"
                    onSubmit={(event) => {
                      event.preventDefault();
                      void changePassword();
                    }}
                  >
                    <h3 class="panel__subtitle">{t("settings.account.password.title")}</h3>
                    <p class="panel__note">{t("settings.account.password.hint")}</p>
                    <div class="field-row">
                      <label class="field">
                        <span class="field__label">{t("settings.account.password.current")}</span>
                        <input
                          class="input"
                          name="current_password"
                          type="password"
                          autocomplete="current-password"
                          value={currentPassword()}
                          onInput={(event) => setCurrentPassword(event.currentTarget.value)}
                        />
                      </label>
                      <label class="field">
                        <span class="field__label">{t("settings.account.password.new")}</span>
                        <input
                          class="input"
                          name="new_password"
                          type="password"
                          autocomplete="new-password"
                          value={newPassword()}
                          onInput={(event) => setNewPassword(event.currentTarget.value)}
                        />
                      </label>
                    </div>
                    <label class="field">
                      <span class="field__label">{t("settings.account.password.again")}</span>
                      <input
                        class="input"
                        name="new_password_again"
                        type="password"
                        autocomplete="new-password"
                        value={againPassword()}
                        onInput={(event) => setAgainPassword(event.currentTarget.value)}
                      />
                    </label>
                    <Show when={passwordError()}>
                      <p class="form__error" role="alert">
                        {passwordError()}
                      </p>
                    </Show>
                    <Show when={passwordChanged()}>
                      <p class="panel__note" role="status">
                        {t("settings.account.password.done")}
                      </p>
                    </Show>
                    <div class="panel__foot panel__foot--end">
                      <button class="btn btn--primary" type="submit" disabled={props.busy}>
                        {props.busy
                          ? t("settings.account.password.working")
                          : t("settings.account.password.action")}
                        <Icon name="arrow-right" size="sm" />
                      </button>
                    </div>
                  </form>
                </section>
              </Show>

              <Show when={shown() === "appearance"}>
                <section class="settings-section">
                  <h2 class="settings-section__title">{t("settings.section.appearance")}</h2>
                  <p class="panel__note">{t("settings.appearance.hint")}</p>
                  <div class="rows" role="radiogroup" aria-label={t("settings.appearance.choices")}>
                    <For each={THEME_CHOICES}>
                      {(choice) => (
                        <label class="row settings-choice">
                          <span class="settings-choice__icon">
                            <Icon name={choice.icon} size="sm" />
                          </span>
                          <span class="row__text">
                            <span class="row__name">{t(choice.label)}</span>
                            <span class="row__meta">{t(choice.hint)}</span>
                          </span>
                          <input
                            class="settings-choice__input"
                            type="radio"
                            name="theme"
                            value={choice.value}
                            checked={themePreference() === choice.value}
                            onChange={() => setTheme(choice.value)}
                          />
                        </label>
                      )}
                    </For>
                  </div>
                </section>
              </Show>
            </section>
          </Show>
        </div>
      </div>
    </div>
  );
}
