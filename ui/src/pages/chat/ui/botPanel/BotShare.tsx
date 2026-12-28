import { createEffect, createMemo, createSignal, For, onCleanup, Show, untrack } from "solid-js";
import {
  type Account,
  type AccountCreditSummary,
  api,
  type Bot,
  type BotAccess,
  type BotTemplateStatusResult,
  type Commands,
  type Computer,
  type Model,
  type Provider,
  type User,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import type { WriteOutcome } from "@/shared/lib/errors";
import { createCopyFeedback } from "@/shared/lib/interaction";
import {
  deploymentCreditGateOf,
  isDeploymentModelBlocked,
  modelEnabled,
  modelUsable,
} from "@/shared/lib/models";
import { freshRequestId } from "@/shared/lib/primitives";
import Avatar from "@/shared/ui/Avatar";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import ConfirmDialog from "@/shared/ui/ConfirmDialog";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import SearchInput from "@/shared/ui/SearchInput";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import { computerIsOwnMachine } from "../../model/computer";
import { refusedAccessMessage, specificAccessError } from "./accessError";
import BotShareCopy from "./BotShareCopy";
import BotTempChatSection from "./BotTempChatSection";
import {
  cloneAccess,
  isPersonalModel,
  nameableUsers,
  personalModelInUse,
  sameAccess,
} from "./shareAccess";
import "./BotShare.css";

type Mode = "use" | "copy";

// The scope the owner is editing toward. A Named scope with no member left is
// kept as Named (rather than silently becoming private) so a Member leaving
// the Space never turns into a private save: the Space still holds Named, just
// with nobody current in it.
type Scope = "everyone" | "named" | "owner_only";

function dedupe(ids: readonly string[]): string[] {
  return [...new Set(ids)];
}

export interface BotShareProps {
  bot: Bot;
  account: Account;
  users: User[];
  computer: Computer | null;
  models: Model[];
  providers: Provider[];
  deploymentCredit?: AccountCreditSummary | null;
  commands: Commands;
  busy: boolean;
  // A one-person Local Deployment shares only a copy, never who may use it.
  soloLocal: boolean;
  // Whether the owner's page can prepare and download a clean copy.
  canSendCopy: boolean;
  // A refusal keeps its reason for the sheet's inline error.
  onAccess: (access: BotAccess) => WriteOutcome | Promise<WriteOutcome>;
  onPrepareCopy: () => void;
  onOpenMemory: () => void;
  onSwitchModel: () => void;
  // Switches the Bot to the Space or Deployment default Model in place so a
  // Personal Model conflict resolves without leaving the Share sheet.
  onUseDefaultModel?: () => Promise<boolean> | boolean;
  // Whether this deployment serves public template links. A Local or
  // non-serving Space keeps only the offline copy action.
  publicPagesEnabled?: boolean;
  // Whether 24-hour temporary Bot chat links are enabled for this Space.
  tempChatEnabled?: boolean;
  // The owner's shared public link status, so the copy pane can publish or
  // update the link from its review.
  templateLink?: BotTemplateStatusResult | null;
  onTemplateLinkChanged?: (bot: string) => unknown;
  onClose: () => void;
}

// The one Share sheet: who may use the live Bot, or sending a clean copy of it.
// The owner edits access here and saves explicitly; the copy pane is the
// template drawer's share surface, mounted on its first visit.
export default function BotShare(props: BotShareProps) {
  const initialMode = (): Mode => (props.soloLocal ? "copy" : "use");
  const [mode, setMode] = createSignal<Mode>(untrack(initialMode));
  const [copyTouched, setCopyTouched] = createSignal(false);
  const [directoryOpen, setDirectoryOpen] = createSignal(false);
  const [query, setQuery] = createSignal("");

  const initialAccess = untrack(() => cloneAccess(props.bot.access));
  const [scope, setScope] = createSignal<Scope>(initialAccess.kind);
  const [selected, setSelected] = createSignal<string[]>(
    initialAccess.kind === "named" ? dedupe(initialAccess.users) : [],
  );
  // The reader-facing reason for the last refused access write. An empty
  // string asks for the calm fallback; only null means there is no error.
  const [error, setError] = createSignal<string | null>(null);
  const [pending, setPending] = createSignal(false);
  const [copyBusy, setCopyBusy] = createSignal(false);
  const [switchingModel, setSwitchingModel] = createSignal(false);
  const [switchModelError, setSwitchModelError] = createSignal<string | null>(null);
  const [inviting, setInviting] = createSignal(false);
  const [inviteError, setInviteError] = createSignal<string | null>(null);
  const inviteCopy = createCopyFeedback();
  let pendingInviteUrl: string | null = null;
  const [confirm, setConfirm] = createSignal<"everyone" | "private" | null>(null);

  let request = 0;
  let modelRequest = 0;
  let inviteRequest = 0;
  onCleanup(() => {
    request += 1;
    modelRequest += 1;
    inviteRequest += 1;
  });

  const canUseTogether = () => !props.soloLocal;
  const onCopyPublished = async () => {
    await props.onTemplateLinkChanged?.(props.bot.id);
  };
  const canSwitchModes = () => canUseTogether() && props.canSendCopy;
  const showTabs = () => canSwitchModes() && !directoryOpen();
  // A personal Local Deployment never renders the access pane, even for the
  // one render before the posture effect syncs the chosen segment.
  const effectiveMode = (): Mode => {
    if (props.soloLocal) return "copy";
    if (mode() === "copy" && props.canSendCopy) return "copy";
    return "use";
  };
  // The copy pane mounts once it is visited and then hides instead of
  // unmounting, so edits in its review survive a look at "Use together";
  // before its first visit it makes no fetch at all.
  const copyVisited = () => copyTouched() || effectiveMode() === "copy" || mode() === "copy";

  // The Users the owner may name, once per account id and never the owner.
  const nameable = createMemo(() => nameableUsers(props.bot.owner, props.users));
  const nameableIds = createMemo(() => new Set(nameable().map((known) => known.id)));

  function userName(id: string): string {
    return (
      props.users.find((known) => known.id === id)?.display_name ??
      (id === props.account.id ? props.account.display_name : id)
    );
  }

  const held = () => props.bot.access ?? { kind: "owner_only" as const };

  // The refusal beside Save: the Space's reason when it gave one for the
  // reader, and the calm fallback otherwise. Either way it names the range
  // the Space really holds now.
  function errorMessage(): string {
    return refusedAccessMessage(error(), held(), props.bot.owner, props.users);
  }

  // The ids the draft still names: current Members, once each, never the owner.
  const pickedIds = createMemo(() => {
    const valid = nameableIds();
    return selected().filter((id) => valid.has(id));
  });
  const pickedSet = createMemo(() => new Set(pickedIds()));

  function draftAccess(): BotAccess {
    const current = scope();
    if (current === "everyone") return { kind: "everyone" };
    if (current === "owner_only") return { kind: "owner_only" };
    return { kind: "named", users: [...pickedIds()].sort() };
  }

  function accessChanged(): boolean {
    return !sameAccess(draftAccess(), held(), props.bot.owner, nameableIds());
  }

  function willShare(): boolean {
    const draft = draftAccess();
    if (draft.kind === "everyone") return true;
    return draft.kind === "named" && draft.users.length > 0;
  }

  const saving = () => props.busy || pending() || switchingModel();
  const editingBlocked = () => props.busy || pending() || switchingModel() || copyBusy();

  // The face row keeps one stable order for the whole sheet visit: the
  // people the Bot already had named come first, then the Space's Members.
  // A click never reorders the row under a finger; selections beyond the four
  // faces are counted on Find and in the directory.
  const faceRank = untrack(() => {
    const known = new Set(nameable().map((user) => user.id));
    const saved =
      initialAccess.kind === "named"
        ? dedupe(initialAccess.users).filter((id) => known.has(id))
        : [];
    const first = new Set(saved);
    return [
      ...saved,
      ...nameable()
        .map((user) => user.id)
        .filter((id) => !first.has(id)),
    ];
  });

  const faces = createMemo(() => {
    const list = nameable();
    const remaining = new Map(list.map((known) => [known.id, known]));
    const ordered: User[] = [];
    for (const id of faceRank) {
      const known = remaining.get(id);
      if (known === undefined) continue;
      ordered.push(known);
      remaining.delete(id);
    }
    for (const known of list) {
      if (remaining.has(known.id)) ordered.push(known);
    }
    return ordered.slice(0, 4);
  });

  function hiddenCheckedCount(): number {
    const total = scope() === "everyone" ? nameable().length : pickedSet().size;
    return total - faces().filter((known) => isPersonChecked(known.id)).length;
  }

  function isPersonChecked(id: string): boolean {
    return scope() === "everyone" || (scope() === "named" && pickedSet().has(id));
  }

  function togglePerson(id: string, checked: boolean) {
    if (editingBlocked()) return;
    if (id === props.bot.owner || !nameableIds().has(id)) return;
    const current = scope();
    if (current === "everyone") {
      if (checked) return;
      const rest = nameable()
        .map((known) => known.id)
        .filter((known) => known !== id);
      if (rest.length === 0) {
        setScope("owner_only");
        setSelected([]);
      } else {
        setScope("named");
        setSelected(rest);
      }
      return;
    }
    const next = pickedIds().filter((known) => known !== id);
    if (checked) next.push(id);
    if (next.length === 0) {
      setScope("owner_only");
      setSelected([]);
      return;
    }
    setScope("named");
    setSelected(next);
  }

  function toggleEveryone(checked: boolean) {
    if (editingBlocked()) return;
    if (checked) {
      setScope("everyone");
      setSelected([]);
      return;
    }
    setScope("owner_only");
    setSelected([]);
  }

  let baseline: BotAccess = untrack(() => cloneAccess(held()));
  let shownBot = untrack(() => props.bot.id);

  function adoptAccess(access: BotAccess) {
    if (access.kind === "everyone") {
      setScope("everyone");
      setSelected([]);
    } else if (access.kind === "named") {
      setScope("named");
      setSelected(dedupe(access.users));
    } else {
      setScope("owner_only");
      setSelected([]);
    }
  }

  // A Member who leaves the Space, or a fresh Users read, recalculates a named
  // draft without changing its scope: pruning a departed id never becomes a
  // save of its own.
  createEffect(
    () => {
      if (scope() !== "named") return null;
      return { valid: pickedIds(), current: selected() };
    },
    (state) => {
      if (state === null) return;
      const { valid, current } = state;
      if (current.length === valid.length && current.every((id, at) => id === valid[at])) {
        return;
      }
      setSelected(valid);
    },
  );

  // What the Space holds is the authority for access. Any authoritative change
  // replaces the draft, so a revocation can never be re-granted by the next
  // edit, and a departed member never turns into a private save. A refusal
  // about the replaced draft stops being news through the rule below.
  createEffect(
    () => ({
      id: props.bot.id,
      owner: props.bot.owner,
      access: cloneAccess(held()),
    }),
    ({ id, owner, access }) => {
      if (id !== shownBot) return;
      if (sameAccess(access, baseline, owner)) return;
      baseline = cloneAccess(access);
      setConfirm(null);
      adoptAccess(access);
    },
  );

  // A failed save stops being news once the draft matches what the Space holds
  // again. A retry leaves the old reason visible until it succeeds or a new
  // refusal replaces it, and no unrelated write or a look at the copy pane
  // clears it.
  createEffect(
    () => ({ failed: error() !== null, changed: accessChanged(), waiting: pending() }),
    ({ failed, changed, waiting }) => {
      if (failed && !changed && !waiting) setError(null);
    },
  );

  // A bot change always starts the sheet from the new Bot's own record.
  createEffect(
    () => ({
      id: props.bot.id,
      mode: initialMode(),
      access: cloneAccess(held()),
    }),
    ({ id, mode: nextMode, access }) => {
      if (id === shownBot) return;
      shownBot = id;
      request += 1;
      modelRequest += 1;
      inviteRequest += 1;
      setPending(false);
      setSwitchingModel(false);
      setSwitchModelError(null);
      setInviting(false);
      setInviteError(null);
      pendingInviteUrl = null;
      setError(null);
      setConfirm(null);
      setDirectoryOpen(false);
      setQuery("");
      setMode(nextMode);
      baseline = cloneAccess(access);
      adoptAccess(access);
    },
  );

  // A personal Local Deployment shares only a copy and a shared Space offers
  // both panes. A posture change while the sheet is open removes the access
  // UI immediately; going the other way reveals the tabs without reopening.
  createEffect(
    () => ({ soloLocal: props.soloLocal, canSendCopy: props.canSendCopy, mode: mode() }),
    ({ soloLocal, canSendCopy, mode: current }) => {
      if (soloLocal) {
        setDirectoryOpen(false);
        setQuery("");
        setConfirm(null);
        if (current !== "copy" && canSendCopy) setMode("copy");
      } else if (!canSendCopy && current === "copy") {
        setMode("use");
      }
    },
  );

  const canShowTempLink = () =>
    !props.soloLocal &&
    props.publicPagesEnabled === true &&
    props.tempChatEnabled === true &&
    props.bot.primary !== true;
  const botUsesPersonalModel = () => personalModelInUse(props.bot, props.models, props.providers);
  const personalModelConflict = () =>
    botUsesPersonalModel() &&
    (willShare() ||
      canShowTempLink() ||
      (!props.soloLocal && props.account.is_admin && nameable().length === 0));
  const creditGate = createMemo(() => deploymentCreditGateOf(props.deploymentCredit));
  const usableSharedModel = (model: Model): boolean =>
    !isPersonalModel(model, props.providers) &&
    model.tools &&
    modelEnabled(model) &&
    modelUsable(model, props.providers) &&
    !isDeploymentModelBlocked(model, creditGate());
  const sharedDefaultModel = () =>
    props.models.find((model) => model.is_default && usableSharedModel(model)) ?? null;
  const hasSharedModel = () => props.models.some(usableSharedModel);
  const canInviteOutside = () =>
    !props.soloLocal && props.account.is_admin && !botUsesPersonalModel();
  const sharingRisk = () => computerIsOwnMachine(props.computer) && willShare();
  const sharedMemoryCount = () => props.bot.owner_memory_count ?? 0;
  const canSave = () =>
    !saving() &&
    accessChanged() &&
    !(willShare() && botUsesPersonalModel()) &&
    !(draftAccess().kind === "named" && pickedIds().length === 0);

  async function useDefaultModelInPlace() {
    if (!props.onUseDefaultModel || switchingModel() || pending() || props.busy) return;
    const botId = props.bot.id;
    const current = ++modelRequest;
    setSwitchingModel(true);
    setSwitchModelError(null);
    try {
      const ok = await props.onUseDefaultModel();
      if (current !== modelRequest || props.bot.id !== botId) return;
      if (!ok) setSwitchModelError(t("bot.share.switchModelFailed"));
    } catch {
      if (current !== modelRequest || props.bot.id !== botId) return;
      setSwitchModelError(t("bot.share.switchModelFailed"));
    } finally {
      if (current === modelRequest) setSwitchingModel(false);
    }
  }

  async function copyOutsideInvite() {
    if (inviting() || !canInviteOutside()) return;
    const botId = props.bot.id;
    const current = ++inviteRequest;
    setInviting(true);
    setInviteError(null);
    try {
      if (pendingInviteUrl === null) {
        const label = Array.from(props.bot.name.trim()).slice(0, 64).join("");
        const answer = await api.createSpaceInvitation(label, freshRequestId(), 1, undefined, {
          kind: "bot",
          id: botId,
        });
        if (current !== inviteRequest || props.bot.id !== botId) return;
        const url = typeof answer?.url === "string" ? answer.url.trim() : "";
        if (url === "") {
          setInviteError(t("settings.invite.createFailed"));
          return;
        }
        pendingInviteUrl = url;
      }
      const outcome = await inviteCopy.copy(pendingInviteUrl);
      if (current !== inviteRequest || props.bot.id !== botId) return;
      if (outcome === "failed") {
        setInviteError(t("settings.invite.copyFailed"));
        return;
      }
      pendingInviteUrl = null;
    } catch {
      if (current !== inviteRequest || props.bot.id !== botId) return;
      setInviteError(t("settings.invite.createFailed"));
    } finally {
      if (current === inviteRequest) setInviting(false);
    }
  }

  function saveLabel(): string {
    if (saving()) return t("bot.access.saving");
    if (error() !== null && accessChanged()) return t("bot.access.save.retry");
    const draft = draftAccess();
    if (!accessChanged()) {
      if (draft.kind === "everyone") return t("bot.share.state.everyone");
      if (draft.kind === "named" && draft.users.length > 0) {
        if (draft.users.length > 2) {
          return t("bot.share.state.namedMany", { count: draft.users.length });
        }
        return t("bot.share.state.named", {
          names: draft.users.map(userName).join(", "),
        });
      }
      return t("bot.share.state.private");
    }
    if (draft.kind === "everyone") return t("bot.share.apply.everyone");
    if (draft.kind === "owner_only") return t("bot.share.apply.private");
    const currentHeld = held();
    if (currentHeld.kind === "owner_only" || currentHeld.kind === "named") {
      const heldUsers = new Set(currentHeld.kind === "named" ? currentHeld.users : []);
      if ([...heldUsers].every((id) => pickedSet().has(id))) {
        const fresh = pickedIds().filter((id) => !heldUsers.has(id));
        if (fresh.length === 1) {
          return t("bot.share.apply.inviteOne", { name: userName(fresh[0] ?? "") });
        }
        if (fresh.length > 1) return t("bot.share.apply.inviteMany", { count: fresh.length });
      }
    }
    return t("bot.share.apply.saveChanges");
  }

  function requestSave() {
    if (!canSave()) return;
    const draft = draftAccess();
    if (draft.kind === "everyone" && held().kind !== "everyone") {
      setConfirm("everyone");
      return;
    }
    if (draft.kind === "owner_only" && held().kind !== "owner_only") {
      setConfirm("private");
      return;
    }
    void writeAccess();
  }

  async function writeAccess() {
    if (!accessChanged() || personalModelConflict() || saving()) return;
    const access = draftAccess();
    if (access.kind === "named" && access.users.length === 0) return;
    const botId = props.bot.id;
    const current = ++request;
    setPending(true);
    let outcome: WriteOutcome;
    try {
      outcome = await props.onAccess(access);
    } catch (reason) {
      outcome = { ok: false, error: reason };
    }
    if (current !== request) return;
    setPending(false);
    if (props.bot.id !== botId) return;
    // Only an explicit successful outcome is the write result; a caller that
    // answers nothing was refused, with no reason to show for it.
    if (outcome?.ok !== true) {
      setError(specificAccessError(outcome?.error));
      return;
    }
    setError(null);
    props.onClose();
  }

  let findButton: HTMLButtonElement | undefined;
  let searchInput: HTMLInputElement | undefined;

  function openDirectory() {
    if (editingBlocked()) return;
    setQuery("");
    setDirectoryOpen(true);
    queueMicrotask(() => {
      if (searchInput?.isConnected) searchInput.focus({ preventScroll: true });
    });
  }

  function closeDirectory() {
    setDirectoryOpen(false);
    setQuery("");
    queueMicrotask(() => {
      if (findButton?.isConnected) findButton.focus({ preventScroll: true });
    });
  }

  function chooseMode(next: Mode) {
    if (next === mode()) return;
    if (next === "copy") setCopyTouched(true);
    setDirectoryOpen(false);
    setQuery("");
    setMode(next);
  }

  const filteredNameable = () => {
    const needle = query().trim().toLowerCase();
    if (needle === "") return nameable();
    return nameable().filter(
      (known) =>
        known.display_name.toLowerCase().includes(needle) ||
        known.id.toLowerCase().includes(needle),
    );
  };

  const title = () =>
    directoryOpen()
      ? t("bot.share.directory.title", { name: props.bot.name })
      : t("bot.share.title", { name: props.bot.name });

  // Everyone includes future members: it must remain revocable even when the
  // current roster is empty and there are no faces to deselect.
  const everyoneRow = () => (
    <Checkbox
      class="bot-share__row bot-share__row--all"
      name="share_all"
      checked={scope() === "everyone"}
      disabled={editingBlocked()}
      onChange={toggleEveryone}
    >
      <span class="bot-share__who">
        <span class="bot-share__all-face" aria-hidden="true">
          <Icon name="users" size="sm" />
        </span>
        <span class="bot-share__row-text">
          <span class="bot-share__row-name">{t("bot.access.everyone")}</span>
          <span class="bot-share__row-note">{t("bot.share.allFutureNote")}</span>
        </span>
      </span>
    </Checkbox>
  );
  const emptyRoster = () => (
    <>
      <p class="bot-share__empty">
        {!props.account.is_admin && props.canSendCopy
          ? t("bot.share.inviteNonAdminNote")
          : t("bot.access.named.empty")}
      </p>
      <Show when={held().kind === "everyone" || scope() === "everyone"}>{everyoneRow()}</Show>
    </>
  );

  return (
    <>
      <DialogShell
        title={title()}
        closeLabel={t("common.close")}
        size="sm"
        class="bot-share"
        data-bot-share-sheet
        rawBody
        busy={saving() || inviting() || copyBusy()}
        headerStart={
          <Show when={directoryOpen()}>
            <IconButton
              icon="chevron-left"
              label={t("common.back")}
              class="bot-share__back"
              data-bot-share-directory-back
              disabled={editingBlocked()}
              onClick={closeDirectory}
            />
          </Show>
        }
        onEscape={() => {
          if (!directoryOpen()) return true;
          closeDirectory();
          return false;
        }}
        onClose={props.onClose}
      >
        <Show when={showTabs()}>
          <div class="bot-share__tabs" data-bot-share-tabs>
            <SegmentedControl<Mode>
              label={t("bot.share.mode")}
              value={effectiveMode()}
              disabled={saving() || copyBusy()}
              items={[
                { value: "use", label: t("bot.share.mode.use"), icon: "users" },
                { value: "copy", label: t("bot.share.mode.copy"), icon: "copy" },
              ]}
              onChange={chooseMode}
            />
          </div>
        </Show>

        <Show when={effectiveMode() !== "copy"}>
          <div class="dialog__body bot-share__body" data-bot-share-pane="use">
            <Show
              when={directoryOpen()}
              fallback={
                <Show when={nameable().length > 0} fallback={emptyRoster()}>
                  <div class="bot-share__faces">
                    <For each={faces()}>
                      {(known) => {
                        const checked = () => isPersonChecked(known.id);
                        return (
                          <button
                            class="bot-share__face"
                            type="button"
                            data-bot-share-avatar={known.id}
                            aria-pressed={checked() ? "true" : "false"}
                            disabled={editingBlocked()}
                            onClick={() => togglePerson(known.id, !checked())}
                          >
                            <span class="bot-share__disc">
                              <Avatar name={known.display_name} class="bot-share__avatar" />
                              <Show when={checked()}>
                                <span class="bot-share__tick" aria-hidden="true">
                                  <Icon name="check" size="sm" />
                                </span>
                              </Show>
                            </span>
                            <span class="bot-share__face-name">{known.display_name}</span>
                          </button>
                        );
                      }}
                    </For>
                    <button
                      ref={(element) => {
                        findButton = element;
                      }}
                      class="bot-share__face bot-share__face--find"
                      type="button"
                      data-bot-share-find
                      aria-label={t("bot.share.find.aria")}
                      disabled={editingBlocked()}
                      onClick={openDirectory}
                    >
                      <span class="bot-share__disc bot-share__disc--find">
                        <Icon name="search" size="sm" />
                        <Show when={hiddenCheckedCount() > 0}>
                          <span class="bot-share__more-count" aria-hidden="true">
                            +{hiddenCheckedCount()}
                          </span>
                        </Show>
                      </span>
                      <span class="bot-share__face-name">{t("bot.share.find")}</span>
                    </button>
                  </div>
                </Show>
              }
            >
              <div class="bot-share__directory" data-bot-share-directory>
                <SearchInput
                  ref={(element) => {
                    searchInput = element;
                  }}
                  name="share_member_search"
                  spellcheck={false}
                  value={query()}
                  onInput={(value) => setQuery(value)}
                  placeholder={t("bot.access.picker.search")}
                  ariaLabel={t("bot.access.picker.search")}
                  clearLabel={t("common.clearSearch")}
                />
                <Show when={nameable().length > 0} fallback={emptyRoster()}>
                  <div class="bot-share__list">
                    <Show when={query().trim() === ""}>{everyoneRow()}</Show>
                    <Show
                      when={filteredNameable().length > 0}
                      fallback={<p class="bot-share__empty">{t("bot.access.picker.noMatch")}</p>}
                    >
                      <For each={filteredNameable()}>
                        {(known) => (
                          <Checkbox
                            class="bot-share__row"
                            name={`share_user_${known.id}`}
                            checked={isPersonChecked(known.id)}
                            disabled={editingBlocked()}
                            onChange={(checked) => togglePerson(known.id, checked)}
                          >
                            <span class="bot-share__who">
                              <Avatar name={known.display_name} small />
                              <span class="bot-share__row-name">{known.display_name}</span>
                            </span>
                          </Checkbox>
                        )}
                      </For>
                    </Show>
                  </div>
                </Show>
              </div>
            </Show>

            <Show when={canInviteOutside()}>
              <div class="bot-share__invite" data-bot-share-invite>
                <p class="bot-share__invite-note">
                  {t("bot.share.inviteNote", { name: props.bot.name })}
                </p>
                <Button
                  variant="quiet"
                  icon={inviteCopy.state() === "copied" ? "check" : "copy"}
                  loading={inviting()}
                  disabled={editingBlocked() || inviting()}
                  data-bot-share-invite-link
                  onClick={() => void copyOutsideInvite()}
                >
                  {inviteCopy.state() === "copied"
                    ? t("settings.people.copied")
                    : t("bot.share.inviteOutside")}
                </Button>
                <Show when={inviteError()}>
                  {(message) => (
                    <p class="field__error bot-share__error" role="alert">
                      {message()}
                    </p>
                  )}
                </Show>
                <span class="sr-only" role="status" aria-live="polite">
                  {inviteCopy.state() === "copied" ? t("settings.people.copied") : ""}
                </span>
              </div>
            </Show>

            <Show when={sharingRisk()}>
              <div class="bot-settings__risk bot-share__warning" role="note" data-sharing-risk-note>
                <p class="bot-section__note">
                  {t("bot.access.risk", { owner: props.account.display_name })}
                </p>
                <Show when={props.computer?.kind === "local"}>
                  <p class="bot-section__note">{t("bot.access.collaboration")}</p>
                </Show>
                <Show when={props.canSendCopy}>
                  <p class="bot-section__note">{t("bot.share.preferCopyForComputer")}</p>
                </Show>
              </div>
            </Show>
            <Show when={personalModelConflict()}>
              <div
                class="bot-settings__risk bot-share__warning"
                role="note"
                data-personal-model-note
              >
                <p class="bot-section__note">{t("bot.access.personalModelWarning")}</p>
                <Show when={!hasSharedModel()}>
                  <p class="bot-section__note">{t("bot.share.personalModelNoShared")}</p>
                </Show>
                <div class="bot-share__warning-actions">
                  <Show
                    when={sharedDefaultModel() !== null && props.onUseDefaultModel !== undefined}
                  >
                    <Button
                      variant="quiet"
                      size="sm"
                      loading={switchingModel()}
                      disabled={editingBlocked()}
                      data-bot-share-use-default-model
                      onClick={() => void useDefaultModelInPlace()}
                    >
                      {switchingModel()
                        ? t("bot.share.switchingModel")
                        : t("bot.share.useDefaultModel", {
                            model:
                              sharedDefaultModel()?.display_name ||
                              sharedDefaultModel()?.name ||
                              "",
                          })}
                    </Button>
                  </Show>
                  <Button
                    variant="link"
                    disabled={editingBlocked()}
                    onClick={() => props.onSwitchModel()}
                  >
                    {t("bot.share.switchModel")}
                  </Button>
                  <Show when={!hasSharedModel() && props.canSendCopy}>
                    <Button
                      variant="link"
                      disabled={editingBlocked()}
                      onClick={() => chooseMode("copy")}
                    >
                      {t("bot.share.mode.copy")}
                    </Button>
                  </Show>
                </div>
                <Show when={switchModelError()}>
                  {(message) => (
                    <p class="field__error bot-share__error" role="alert">
                      {message()}
                    </p>
                  )}
                </Show>
              </div>
            </Show>

            <Show when={canShowTempLink()}>
              <BotTempChatSection
                bot={props.bot}
                commands={props.commands}
                disabled={editingBlocked()}
                personalModelBlocked={botUsesPersonalModel()}
              />
            </Show>
          </div>

          <footer class="dialog__foot bot-share__foot">
            <div class="bot-share__privacy">
              <p class="bot-share__private">
                <Icon name="lock" size="sm" />
                <span>{t("bot.share.privateChats")}</span>
              </p>
              <Show when={willShare() && sharedMemoryCount() > 0}>
                <Button
                  variant="link"
                  data-shared-memory-note
                  disabled={editingBlocked()}
                  onClick={() => props.onOpenMemory()}
                >
                  {t("bot.share.sharedMemory", { count: sharedMemoryCount() })}
                  <Icon name="chevron-right" size="sm" />
                </Button>
              </Show>
            </div>
            <Show when={error() !== null}>
              <p class="field__error bot-share__error" role="alert" data-bot-access-error>
                {errorMessage()}
              </p>
            </Show>
            <Button
              variant="primary"
              wide
              data-bot-share-save
              disabled={!canSave()}
              onClick={requestSave}
            >
              {saveLabel()}
            </Button>
          </footer>
        </Show>

        <Show when={copyVisited()}>
          <div
            class="bot-share__pane"
            data-bot-share-pane="copy"
            hidden={effectiveMode() !== "copy"}
          >
            <BotShareCopy
              bot={props.bot}
              commands={props.commands}
              active={effectiveMode() === "copy"}
              onBusyChange={setCopyBusy}
              onPrepare={props.onPrepareCopy}
              publicPagesEnabled={props.publicPagesEnabled}
              templateLink={props.templateLink}
              onPublished={props.onTemplateLinkChanged ? onCopyPublished : undefined}
              onClose={props.onClose}
            />
          </div>
        </Show>
      </DialogShell>

      <Show when={confirm()}>
        {(kind) => {
          const everyone = () => kind() === "everyone";
          return (
            <ConfirmDialog
              class="bot-share-confirm"
              title={
                everyone()
                  ? t("bot.share.confirmEveryone.title", { name: props.bot.name })
                  : t("bot.share.confirmPrivate.title", { name: props.bot.name })
              }
              message={
                everyone()
                  ? t("bot.share.confirmEveryone.note")
                  : t("bot.share.confirmPrivate.note", { name: props.bot.name })
              }
              confirmLabel={
                everyone()
                  ? t("bot.share.confirmEveryone.confirm")
                  : t("bot.share.confirmPrivate.confirm")
              }
              cancelLabel={t("common.cancel")}
              tone={everyone() ? undefined : "danger"}
              onConfirm={() => {
                setConfirm(null);
                void writeAccess();
              }}
              onCancel={() => setConfirm(null)}
            />
          );
        }}
      </Show>
    </>
  );
}
