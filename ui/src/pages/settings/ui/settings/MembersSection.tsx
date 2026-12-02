import { For, Show } from "solid-js";
import type { Account, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import { roleLabel } from "./labels";
import type { SectionProps } from "./SectionProps";
import type { createMembersSectionState } from "./sectionState";

export default function MembersSection(
  props: SectionProps & {
    state: ReturnType<typeof createMembersSectionState>;
    account: Account;
    users: User[];
    welcomeBot: boolean;
    standingWorkPaused: boolean;
    canManage: boolean;
    busy: boolean;
    onSetRole: (user: string, role: "admin" | "member") => Promise<boolean>;
    onTransfer: (user: string) => Promise<boolean>;
    onWelcomeBot: (value: boolean) => Promise<boolean>;
    onToggleStandingWorkPaused: (value: boolean) => Promise<boolean>;
    onAuthenticatorReset: (user: string) => Promise<boolean>;
  },
) {
  const {
    armedTransfer,
    setArmedTransfer,
    armedAuthenticatorReset,
    setArmedAuthenticatorReset,
    welcomeWanted,
    setWelcomeWanted,
  } = props.state;
  // What the signed-in account may do here: only the Space Owner changes a role
  // or transfers the Space.
  const administers = () => props.account.is_admin;
  const owns = () => props.account.role === "owner";
  // The invitation whose revoke the Owner or an Admin armed with a first press,
  // and the User a transfer was armed for. Deleting and transferring change who
  // the Space is, so both ask twice.
  // Losing an Authenticator needs an Admin's reset. It asks twice, like the
  // other destructive actions in this dialog.
  // The switch shows the value the Admin just chose while the write is on its
  // way: a switch that snapped back would say the press did nothing. When the
  // answer lands, the Space's value is the one it shows again.
  const welcomeOn = () => welcomeWanted() ?? props.welcomeBot;

  async function chooseWelcomeBot(value: boolean) {
    setWelcomeWanted(value);
    await props.onWelcomeBot(value);
    setWelcomeWanted(null);
  }

  async function changeRole(user: User, role: "admin" | "member") {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onSetRole(user.id, role)) props.onNote("settings.people.role.done");
  }

  async function transfer(user: User) {
    if (props.busy) return;
    if (armedTransfer() !== user.id) {
      setArmedTransfer(user.id);
      return;
    }
    setArmedTransfer(null);
    props.onNote(null);
    if (await props.onTransfer(user.id)) props.onNote("settings.people.transfer.done");
  }

  async function resetAuthenticator(user: User) {
    if (props.busy) return;
    if (armedAuthenticatorReset() !== user.id) {
      setArmedAuthenticatorReset(user.id);
      return;
    }
    setArmedAuthenticatorReset(null);
    props.onNote(null);
    if (await props.onAuthenticatorReset(user.id)) {
      props.onNote("settings.members.authenticator.reset.done");
    }
  }

  return (
    <Show when={props.shown}>
      <section class="settings-section">
        <h2 class="settings-section__title">{t("settings.section.members")}</h2>
        <Show when={props.canManage}>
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
          <div class="field">
            <label class="check">
              <input
                type="checkbox"
                name="standing_work_paused"
                checked={props.standingWorkPaused}
                disabled={props.busy}
                onChange={(event) =>
                  void props.onToggleStandingWorkPaused(event.currentTarget.checked)
                }
              />
              <span>{t("settings.people.standingWorkPaused")}</span>
            </label>
            <p class="panel__note">{t("settings.people.standingWorkPaused.hint")}</p>
          </div>
        </Show>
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
                    <Show when={user.authenticator}>
                      <span class="row__meta">
                        <Icon name="key" size="sm" /> {t("settings.members.authenticator.on")}
                      </span>
                    </Show>
                  </span>
                  {/* The Space Owner's role changes only by transfer, and
                      a User never changes its own: both controls stay off
                      the Owner's row and the reader's own. */}
                  <Show when={owns() && user.role !== "owner" && user.id !== props.account.id}>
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
                      class={`btn ${armedTransfer() === user.id ? "btn--danger" : "btn--quiet"}`}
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
                  {/* A User removes their own with a code in Account; a
                      reset is for another User's. */}
                  <Show when={administers() && user.authenticator && user.id !== props.account.id}>
                    <button
                      class={`btn ${
                        armedAuthenticatorReset() === user.id ? "btn--danger" : "btn--quiet"
                      }`}
                      type="button"
                      disabled={props.busy}
                      onClick={() => void resetAuthenticator(user)}
                    >
                      <Icon name="key" size="sm" />
                      {armedAuthenticatorReset() === user.id
                        ? t("settings.members.authenticator.reset.armed")
                        : t("settings.members.authenticator.reset")}
                    </button>
                  </Show>
                </div>
              )}
            </For>
          </div>
        </Show>
      </section>
    </Show>
  );
}
