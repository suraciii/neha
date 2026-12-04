import { For, Show } from "solid-js";
import type { Account, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import type { SettingsReadStatus } from "../../model/store";
import { roleLabel } from "./labels";
import type { SectionProps } from "./SectionProps";
import type { createMembersSectionState } from "./sectionState";

export default function MembersSection(
  props: SectionProps & {
    state: ReturnType<typeof createMembersSectionState>;
    account: Account;
    users: User[];
    status: SettingsReadStatus;
    hosted: boolean | null;
    canManage: boolean;
    busy: boolean;
    onRefresh: () => Promise<void>;
    onSetRole: (user: string, role: "admin" | "member") => Promise<boolean>;
    onTransfer: (user: string) => Promise<boolean>;
    onAuthenticatorReset: (user: string) => Promise<boolean>;
  },
) {
  const { armedTransfer, setArmedTransfer, armedAuthenticatorReset, setArmedAuthenticatorReset } =
    props.state;
  // Only the Space Owner changes a role or transfers the Space. A Hosted
  // roster follows the same Record as a Local one.
  const owns = () => props.canManage && props.account.role === "owner";
  // The invitation whose revoke the Owner or an Admin armed with a first press,
  // and the User a transfer was armed for. Deleting and transferring change who
  // the Space is, so both ask twice.
  // Losing an Authenticator needs an Admin's reset. It asks twice, like the
  // other destructive actions in this dialog.
  async function changeRole(user: User, role: "admin" | "member") {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onSetRole(user.id, role)) props.onNote("settings.people.role.done");
  }

  async function transfer(user: User) {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onTransfer(user.id)) {
      setArmedTransfer(null);
      props.onNote("settings.people.transfer.done");
    }
  }

  async function resetAuthenticator(user: User) {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onAuthenticatorReset(user.id)) {
      setArmedAuthenticatorReset(null);
      props.onNote("settings.members.authenticator.reset.done");
    }
  }

  return (
    <Show when={props.shown}>
      <section class="settings-section">
        <h2 class="settings-section__title">{t("settings.section.members")}</h2>
        <Show when={props.status === "error"}>
          <div class="panel__foot panel__foot--end">
            <p class="panel__note">{t("settings.read.error")}</p>
            <button
              class="btn btn--quiet"
              type="button"
              disabled={props.busy || props.status === "loading"}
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
        <Show when={props.users.length > 0}>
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
                    <Show when={props.hosted === false && user.authenticator}>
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
                    <InlineConfirm
                      armed={armedTransfer() === user.id}
                      label={t("settings.people.transfer")}
                      confirmLabel={t("settings.people.transfer.armed", {
                        name: user.display_name,
                      })}
                      hint={t("settings.people.transfer.hint", { name: user.display_name })}
                      disabled={props.busy}
                      onArm={() => setArmedTransfer(user.id)}
                      onCancel={() => setArmedTransfer(null)}
                      onConfirm={() => transfer(user)}
                    />
                  </Show>
                  {/* A User removes their own with a code in Account; a
                      reset is for another User's. */}
                  <Show
                    when={
                      props.canManage &&
                      props.hosted === false &&
                      user.authenticator &&
                      user.id !== props.account.id
                    }
                  >
                    <InlineConfirm
                      armed={armedAuthenticatorReset() === user.id}
                      label={t("settings.members.authenticator.reset")}
                      confirmLabel={t("settings.members.authenticator.reset.armed")}
                      hint={t("settings.members.authenticator.reset.hint", {
                        name: user.display_name,
                      })}
                      disabled={props.busy}
                      onArm={() => setArmedAuthenticatorReset(user.id)}
                      onCancel={() => setArmedAuthenticatorReset(null)}
                      onConfirm={() => resetAuthenticator(user)}
                    />
                  </Show>
                </div>
              )}
            </For>
          </div>
        </Show>
        <Show when={props.status === "ready" && props.users.length === 0}>
          <p class="rows__empty">{t("settings.people.empty")}</p>
        </Show>
      </section>
    </Show>
  );
}
