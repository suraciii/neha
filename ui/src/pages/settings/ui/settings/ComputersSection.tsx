import { createMemo, For, Show } from "solid-js";
import type { Bot, Computer } from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import type { AdminComputer, DesktopCapability } from "../../model/store";
import type { SectionProps } from "./SectionProps";
import type { createComputersSectionState } from "./sectionState";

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

export default function ComputersSection(
  props: SectionProps & {
    state: ReturnType<typeof createComputersSectionState>;
    admin: boolean;
    computers: Computer[];
    bots: Bot[];
    computersCapability: DesktopCapability;
    adminComputers: AdminComputer[];
    busy: boolean;
    onCreate: (input: { name: string; sharing: Computer["sharing"] }) => Promise<boolean>;
    onRename: (computer: string, name: string) => Promise<boolean>;
    onSetDesktopQuotas: (perUser: number, perSpace: number) => Promise<boolean>;
    onStopAdminComputer: (computer: string) => Promise<boolean>;
    onOpenDesktop: (bot: string) => void;
    onWake: (computer: string) => Promise<boolean>;
    onStop: (computer: string) => Promise<boolean>;
    onDelete: (computer: string) => Promise<boolean>;
    onShare: (computer: string) => Promise<boolean>;
    onReset: (computer: string) => Promise<boolean>;
    onAdd: (code: string) => Promise<boolean>;
    onRevoke: (computer: string) => Promise<boolean>;
  },
) {
  const {
    armedReset,
    setArmedReset,
    armedDesktopDelete,
    setArmedDesktopDelete,
    renaming,
    setRenaming,
    renameDraft,
    setRenameDraft,
    editingQuotas,
    setEditingQuotas,
    quotaUserDraft,
    setQuotaUserDraft,
    quotaSpaceDraft,
    setQuotaSpaceDraft,
    armedAdminStop,
    setArmedAdminStop,
    computerName,
    setComputerName,
    computerSharing,
    setComputerSharing,
    pairingCode,
    setPairingCode,
    armedComputerRevoke,
    setArmedComputerRevoke,
  } = props.state;
  // The Computers the browser client lists here: every User has one built-in
  // Space Computer, which has no control in this list.
  const managed = createMemo(() => props.computers.filter((computer) => !computer.space));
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
        : t(
            bot.grants.length === 1
              ? "settings.computers.access.folders.one"
              : "settings.computers.access.folders",
            { count: bot.grants.length },
          );
  };

  async function createComputer() {
    const name = computerName().trim();
    if (name === "" || props.busy) return;
    props.onNote(null);
    if (await props.onCreate({ name, sharing: computerSharing() })) {
      setComputerName("");
      setComputerSharing("exclusive");
      props.onNote("settings.computers.create.done");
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
    props.onNote(null);
    if (await props.onRename(computer, name)) {
      cancelRename();
      props.onNote("settings.computers.rename.done");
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
    props.onNote(null);
    if (await props.onSetDesktopQuotas(perUser, perSpace)) {
      setEditingQuotas(false);
      props.onNote("settings.computers.quotas.done");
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
    props.onNote(null);
    if (await props.onStopAdminComputer(computer.id)) {
      props.onNote("settings.computers.admin.stop.done");
    }
  }

  // An exclusive Computer refuses a second Bot, so making it shared is how its
  // owner lets another one use it.
  async function shareComputer(computer: string) {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onShare(computer)) props.onNote("settings.computers.share.done");
  }

  async function addComputer() {
    const code = pairingCode().trim();
    if (code === "" || props.busy) return;
    props.onNote(null);
    if (await props.onAdd(code)) {
      setPairingCode("");
      props.onNote("settings.computers.add.done");
    }
  }

  async function revokeComputer(computer: string) {
    if (props.busy) return;
    if (armedComputerRevoke() !== computer) {
      setArmedComputerRevoke(computer);
      return;
    }
    setArmedComputerRevoke(null);
    props.onNote(null);
    if (await props.onRevoke(computer)) props.onNote("settings.computers.revoke.done");
  }

  async function reset(computer: string) {
    if (props.busy) return;
    if (armedReset() !== computer) {
      setArmedReset(computer);
      return;
    }
    setArmedReset(null);
    if (await props.onReset(computer)) props.onNote("settings.computers.reset.done");
  }

  async function deleteDesktop(computer: string) {
    if (props.busy) return;
    if (armedDesktopDelete() !== computer) {
      setArmedDesktopDelete(computer);
      return;
    }
    setArmedDesktopDelete(null);
    props.onNote(null);
    if (await props.onDelete(computer)) {
      props.onNote("settings.computers.desktop.delete.done");
    }
  }

  return (
    <Show when={props.shown}>
      <section class="settings-section">
        <h2 class="settings-section__title">{t("settings.section.computers")}</h2>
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
                        <span class="field__label">{t("settings.computers.rename.name")}</span>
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
                        fallback={<span class="chip">{t("settings.computers.bots.none")}</span>}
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
                      computer.kind === "hosted" && !computer.space && renaming() !== computer.id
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
                  <Show when={computer.kind === "hosted" && computer.sharing === "exclusive"}>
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
                        armedComputerRevoke() === computer.id ? "btn--danger" : "btn--quiet"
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
                      <span class="field__hint">{t("settings.computers.revoke.hint")}</span>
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
                      computer.kind === "hosted" && !computer.space && botsOn(computer).length === 0
                    }
                  >
                    <button
                      class={`btn ${
                        armedDesktopDelete() === computer.id ? "btn--danger" : "btn--quiet"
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
                      <span class="field__hint">{t("settings.computers.desktop.delete.hint")}</span>
                    </Show>
                  </Show>
                  {/* A reset clears a Hosted Workspace's files, and only a
                      Hosted Computer can be reset. */}
                  <Show when={computer.kind === "hosted"}>
                    <button
                      class={`btn ${armedReset() === computer.id ? "btn--danger" : "btn--quiet"}`}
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
          fallback={<p class="panel__note">{t("settings.computers.desktop.unavailable")}</p>}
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
              {t(
                props.computersCapability.limit === 1
                  ? "settings.computers.desktop.quota.one"
                  : "settings.computers.desktop.quota",
                {
                  used: props.computersCapability.used,
                  limit: props.computersCapability.limit,
                },
              )}
            </span>
            <Show when={props.computersCapability.used >= props.computersCapability.limit}>
              <span class="field__hint">{t("settings.computers.desktop.full")}</span>
            </Show>
            <span class="field__hint">{t("settings.computers.create.hint")}</span>
          </form>
        </Show>

        <Show when={props.computersCapability.desktops && props.admin}>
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
                  <span class="field__label">{t("settings.computers.quotas.perUser")}</span>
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
                  <span class="field__label">{t("settings.computers.quotas.perSpace")}</span>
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

        <Show when={props.admin && props.computersCapability.desktops}>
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
              {props.busy ? t("settings.computers.add.adding") : t("settings.computers.add.action")}
              <Icon name="arrow-right" size="sm" />
            </button>
          </div>
        </form>
      </section>
    </Show>
  );
}
