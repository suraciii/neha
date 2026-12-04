//! The administrator view: invitations, accounts, and Spaces.

import type { JSX } from "@solidjs/web";
import { createUniqueId, For, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { invitationTime, statusLabel } from "../model/hostFormat";
import type { AdminAccount, AdminSpace, AdminTab } from "../model/hostTypes";

const adminTabs: AdminTab[] = ["invitations", "accounts", "spaces"];

const adminTabKeys = {
  invitations: "host.admin.tabs.invitations",
  accounts: "host.admin.tabs.accounts",
  spaces: "host.admin.tabs.spaces",
} as const;

export interface AdminViewProps {
  adminTab: AdminTab;
  onTab: (tab: AdminTab) => void;
  adminAccounts: AdminAccount[];
  adminSpaces: AdminSpace[];
  busy: boolean;
  domain: string | undefined;
  accountId: string | undefined;
  armedAccount: string | null;
  armedSpace: string | null;
  protectedAccount: (value: AdminAccount) => boolean;
  toggleAccount: (value: AdminAccount) => void;
  toggleSpace: (value: AdminSpace) => void;
  restoreSpace: (value: AdminSpace) => void;
  invitationControls: (space: boolean) => JSX.Element;
}

export default function AdminView(props: AdminViewProps) {
  let adminTabsElement: HTMLDivElement | undefined;

  function keydown(event: KeyboardEvent) {
    const current = adminTabs.indexOf(props.adminTab);
    let next: number | undefined;
    if (event.key === "ArrowRight") next = (current + 1) % adminTabs.length;
    else if (event.key === "ArrowLeft") next = (current - 1 + adminTabs.length) % adminTabs.length;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = adminTabs.length - 1;
    if (next === undefined) return;
    event.preventDefault();
    const nextTab = adminTabs[next];
    if (nextTab === undefined) return;
    props.onTab(nextTab);
    queueMicrotask(() =>
      adminTabsElement?.querySelectorAll<HTMLButtonElement>('[role="tab"]')[next]?.focus(),
    );
  }

  return (
    <section class="host__admin" aria-busy={props.busy ? "true" : "false"}>
      <div class="host__admin-head">
        <div>
          <h1>{t("host.admin.title")}</h1>
          <p class="host__muted">{t("host.admin.hint")}</p>
        </div>
        <a class="btn btn--quiet" href="/">
          {t("host.admin.back")}
        </a>
      </div>

      <div
        ref={(element) => {
          adminTabsElement = element;
        }}
        class="host__tabs"
        role="tablist"
        aria-label={t("host.admin.tabs_label")}
        onKeyDown={keydown}
      >
        <For each={adminTabs}>
          {(tab) => (
            <button
              class="host__tab"
              type="button"
              role="tab"
              id={`host-admin-tab-${tab}`}
              aria-selected={props.adminTab === tab ? "true" : "false"}
              aria-controls={`host-admin-panel-${tab}`}
              tabindex={props.adminTab === tab ? 0 : -1}
              onClick={() => props.onTab(tab)}
            >
              {t(adminTabKeys[tab])}
            </button>
          )}
        </For>
      </div>

      <Show when={props.adminTab === "invitations"}>
        <div
          id="host-admin-panel-invitations"
          role="tabpanel"
          aria-labelledby="host-admin-tab-invitations"
          tabindex={0}
        >
          <section class="host__section host__operator">
            <h2>{t("host.admin.invitations.title")}</h2>
            <p class="host__muted">{t("host.admin.invitations.hint")}</p>
            {props.invitationControls(false)}
          </section>
        </div>
      </Show>

      <Show when={props.adminTab === "accounts"}>
        <div
          id="host-admin-panel-accounts"
          role="tabpanel"
          aria-labelledby="host-admin-tab-accounts"
          tabindex={0}
        >
          <section class="host__section" aria-labelledby="host-admin-accounts-title">
            <h2 id="host-admin-accounts-title">{t("host.admin.accounts.title")}</h2>
            <p class="host__muted">{t("host.admin.accounts.hint")}</p>
            <Show
              when={props.adminAccounts.length > 0}
              fallback={<p class="host__muted">{t("host.admin.accounts.empty")}</p>}
            >
              <div class="host__table-wrap">
                <table class="host__table">
                  <thead>
                    <tr>
                      <th scope="col">{t("host.admin.accounts.id")}</th>
                      <th scope="col">{t("host.admin.accounts.email")}</th>
                      <th scope="col">{t("host.admin.accounts.name")}</th>
                      <th scope="col">{t("host.admin.accounts.role")}</th>
                      <th scope="col">{t("host.admin.accounts.status")}</th>
                      <th scope="col">{t("host.admin.accounts.quota")}</th>
                      <th scope="col">{t("host.admin.accounts.action")}</th>
                    </tr>
                  </thead>
                  <tbody>
                    <For each={props.adminAccounts}>
                      {(entry) => {
                        const resuming = entry.status === "disabled";
                        return (
                          <tr>
                            <td data-label={t("host.admin.accounts.id")}>
                              <code class="host__id">{entry.id}</code>
                            </td>
                            <td data-label={t("host.admin.accounts.email")}>
                              <span class="host__email">{entry.email}</span>
                            </td>
                            <td data-label={t("host.admin.accounts.name")}>{entry.display_name}</td>
                            <td data-label={t("host.admin.accounts.role")}>
                              {t(
                                entry.is_operator
                                  ? "host.admin.role.operator"
                                  : "host.admin.role.account",
                              )}
                            </td>
                            <td data-label={t("host.admin.accounts.status")}>
                              <span class={`host__status host__status--${entry.status}`}>
                                {statusLabel(entry.status)}
                              </span>
                            </td>
                            <td data-label={t("host.admin.accounts.quota")}>{entry.space_quota}</td>
                            <td data-label={t("host.admin.accounts.action")}>
                              <Show
                                when={props.protectedAccount(entry)}
                                fallback={
                                  <Show
                                    when={entry.status === "active" || entry.status === "disabled"}
                                  >
                                    <button
                                      class={`btn ${resuming ? "btn--quiet" : "btn--danger"}`}
                                      type="button"
                                      onClick={() => props.toggleAccount(entry)}
                                      disabled={props.busy}
                                      aria-label={
                                        props.armedAccount === entry.id
                                          ? t(
                                              resuming
                                                ? "host.admin.accounts.resume_confirm_aria"
                                                : "host.admin.accounts.disable_confirm_aria",
                                              { email: entry.email },
                                            )
                                          : t(
                                              resuming
                                                ? "host.admin.accounts.resume_aria"
                                                : "host.admin.accounts.disable_aria",
                                              { email: entry.email },
                                            )
                                      }
                                    >
                                      {props.busy
                                        ? t("host.admin.working")
                                        : props.armedAccount === entry.id
                                          ? t(
                                              resuming
                                                ? "host.admin.accounts.resume_armed"
                                                : "host.admin.accounts.disable_armed",
                                            )
                                          : t(
                                              resuming
                                                ? "host.admin.accounts.resume"
                                                : "host.admin.accounts.disable",
                                            )}
                                    </button>
                                  </Show>
                                }
                              >
                                <span class="host__protected">
                                  {t(
                                    entry.id === props.accountId
                                      ? "host.admin.accounts.protected_self"
                                      : "host.admin.accounts.protected",
                                  )}
                                </span>
                              </Show>
                            </td>
                          </tr>
                        );
                      }}
                    </For>
                  </tbody>
                </table>
              </div>
            </Show>
          </section>
        </div>
      </Show>

      <Show when={props.adminTab === "spaces"}>
        <div
          id="host-admin-panel-spaces"
          role="tabpanel"
          aria-labelledby="host-admin-tab-spaces"
          tabindex={0}
        >
          <section class="host__section" aria-labelledby="host-admin-spaces-title">
            <h2 id="host-admin-spaces-title">{t("host.admin.spaces.title")}</h2>
            <p class="host__muted">{t("host.admin.spaces.hint")}</p>
            <Show
              when={props.adminSpaces.length > 0}
              fallback={<p class="host__muted">{t("host.admin.spaces.empty")}</p>}
            >
              <div class="host__table-wrap">
                <table class="host__table">
                  <thead>
                    <tr>
                      <th scope="col">{t("host.admin.spaces.id")}</th>
                      <th scope="col">{t("host.admin.spaces.address")}</th>
                      <th scope="col">{t("host.admin.spaces.name")}</th>
                      <th scope="col">{t("host.admin.spaces.owner")}</th>
                      <th scope="col">{t("host.admin.spaces.status")}</th>
                      <th scope="col">{t("host.admin.spaces.action")}</th>
                    </tr>
                  </thead>
                  <tbody>
                    <For each={props.adminSpaces}>
                      {(entry) => {
                        const resuming = entry.status === "disabled";
                        const restoreHintId = createUniqueId();
                        return (
                          <tr>
                            <td data-label={t("host.admin.spaces.id")}>
                              <code class="host__id">{entry.id}</code>
                            </td>
                            <td data-label={t("host.admin.spaces.address")}>
                              <span class="host__address">
                                {entry.address}.{props.domain}
                              </span>
                            </td>
                            <td data-label={t("host.admin.spaces.name")}>{entry.name}</td>
                            <td data-label={t("host.admin.spaces.owner")}>
                              <span class="host__email">{entry.owner_email}</span>
                            </td>
                            <td data-label={t("host.admin.spaces.status")}>
                              <span class={`host__status host__status--${entry.status}`}>
                                {statusLabel(entry.status)}
                              </span>
                              <Show
                                when={entry.status === "deleted" && entry.deleted_at !== undefined}
                              >
                                <span class="host__delete-time">
                                  {t("host.admin.spaces.delete_time", {
                                    time: invitationTime(entry.deleted_at ?? 0),
                                  })}
                                </span>
                              </Show>
                            </td>
                            <td data-label={t("host.admin.spaces.action")}>
                              <Show
                                when={entry.status === "deleted"}
                                fallback={
                                  <Show
                                    when={entry.status === "active" || entry.status === "disabled"}
                                  >
                                    <button
                                      class={`btn ${resuming ? "btn--quiet" : "btn--danger"}`}
                                      type="button"
                                      onClick={() => props.toggleSpace(entry)}
                                      disabled={props.busy}
                                      aria-busy={props.busy ? "true" : "false"}
                                      aria-label={
                                        props.armedSpace === entry.id
                                          ? t(
                                              resuming
                                                ? "host.admin.spaces.resume_confirm_aria"
                                                : "host.admin.spaces.disable_confirm_aria",
                                              { name: entry.name },
                                            )
                                          : t(
                                              resuming
                                                ? "host.admin.spaces.resume_aria"
                                                : "host.admin.spaces.disable_aria",
                                              { name: entry.name },
                                            )
                                      }
                                    >
                                      {props.busy
                                        ? t("host.admin.working")
                                        : props.armedSpace === entry.id
                                          ? t(
                                              resuming
                                                ? "host.admin.spaces.resume_armed"
                                                : "host.admin.spaces.disable_armed",
                                            )
                                          : t(
                                              resuming
                                                ? "host.admin.spaces.resume"
                                                : "host.admin.spaces.disable",
                                            )}
                                    </button>
                                  </Show>
                                }
                              >
                                <div class="host__space-admin-action">
                                  <button
                                    class="btn btn--quiet"
                                    type="button"
                                    onClick={() => props.restoreSpace(entry)}
                                    disabled={props.busy}
                                    aria-busy={props.busy ? "true" : "false"}
                                    aria-label={t(
                                      props.armedSpace === entry.id
                                        ? "host.admin.spaces.restore_confirm_aria"
                                        : "host.admin.spaces.restore_aria",
                                      { name: entry.name },
                                    )}
                                    aria-describedby={
                                      props.armedSpace === entry.id ? restoreHintId : undefined
                                    }
                                  >
                                    {props.busy
                                      ? t("host.admin.working")
                                      : props.armedSpace === entry.id
                                        ? t("host.admin.spaces.restore_armed")
                                        : t("host.admin.spaces.restore")}
                                  </button>
                                  <Show when={props.armedSpace === entry.id}>
                                    <p class="host__restore-hint" id={restoreHintId}>
                                      {t("host.admin.spaces.restore_hint")}
                                    </p>
                                  </Show>
                                </div>
                              </Show>
                            </td>
                          </tr>
                        );
                      }}
                    </For>
                  </tbody>
                </table>
              </div>
            </Show>
          </section>
        </div>
      </Show>
    </section>
  );
}
