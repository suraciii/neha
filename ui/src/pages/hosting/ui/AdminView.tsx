//! The administrator view: invitations, accounts, and Spaces.

import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, For, Show, untrack } from "solid-js";
import type { RegistrationMode } from "@/shared/api";
import { t } from "@/shared/i18n";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import PageHeader from "@/shared/ui/PageHeader";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import StatePill from "@/shared/ui/StatePill";
import TabBar from "@/shared/ui/TabBar";
import type { AdminBillingController } from "../model/adminBillingActions";
import { invitationTime, statusLabel } from "../model/hostFormat";
import type { AdminAccount, AdminSpace, AdminSystemView, AdminTab } from "../model/hostTypes";
import AdminCreditsTab from "./AdminCreditsTab";
import AdminModelsTab from "./AdminModelsTab";
import AdminSystemTab from "./AdminSystemTab";

const MULTI_ADMIN_TABS: AdminTab[] = [
  "invitations",
  "accounts",
  "spaces",
  "models",
  "credits",
  "system",
];
const SINGLE_ADMIN_TABS: AdminTab[] = ["accounts", "access", "system"];

const adminTabKeys = {
  invitations: "host.admin.tabs.invitations",
  access: "host.admin.tabs.access",
  accounts: "host.admin.tabs.accounts",
  spaces: "host.admin.tabs.spaces",
  models: "host.admin.tabs.models",
  credits: "host.admin.tabs.credits",
  system: "host.admin.tabs.system",
} as const;

export interface AdminViewProps {
  singleSpace?: boolean;
  adminTab: AdminTab;
  onTab: (tab: AdminTab) => void;
  adminAccounts: AdminAccount[];
  adminSpaces: AdminSpace[];
  adminSystem: AdminSystemView | null;
  loadingSystem?: boolean;
  operatorEmail?: string | null;
  busy: boolean;
  domain: string | undefined;
  accountId: string | undefined;
  armedAccount: string | null;
  armedResetAuthenticator: string | null;
  armedSpace: string | null;
  armedReleaseAddress: string | null;
  onCancelAccount: () => void;
  onCancelResetAuthenticator: () => void;
  onCancelSpace: () => void;
  onCancelReleaseAddress: () => void;
  protectedAccount: (value: AdminAccount) => boolean;
  toggleAccount: (value: AdminAccount) => Promise<void>;
  resetAccountAuthenticator: (value: AdminAccount) => Promise<void>;
  toggleSpace: (value: AdminSpace) => Promise<void>;
  restoreSpace: (value: AdminSpace) => Promise<void>;
  releaseSpaceAddress: (value: AdminSpace) => Promise<void>;
  onTestMail: (to: string) => Promise<boolean>;
  invitationControls: () => JSX.Element;
  billing: AdminBillingController;
  registrationMode: RegistrationMode;
  defaultSpaceQuota: number;
  onSaveAdmission: (mode: RegistrationMode, defaultSpaceQuota: number) => Promise<void>;
  emailVerification: boolean;
  accountEmailVerified: boolean;
}

export default function AdminView(props: AdminViewProps) {
  let adminTabsElement: HTMLDivElement | undefined;
  const [draftMode, setDraftMode] = createSignal<RegistrationMode>(
    untrack(() => props.registrationMode),
  );
  const [draftQuota, setDraftQuota] = createSignal(String(untrack(() => props.defaultSpaceQuota)));

  createEffect(
    () => [props.registrationMode, props.defaultSpaceQuota] as const,
    ([mode, quota]) => {
      setDraftMode(mode);
      setDraftQuota(String(quota));
    },
  );

  const tabs = () => (props.singleSpace ? SINGLE_ADMIN_TABS : MULTI_ADMIN_TABS);
  const activeTab = () => {
    const list = tabs();
    return list.includes(props.adminTab) ? props.adminTab : (list[0] ?? props.adminTab);
  };

  function submitAdmission(event: SubmitEvent) {
    event.preventDefault();
    const parsed = Number.parseInt(draftQuota(), 10);
    const quota = Number.isFinite(parsed) && parsed >= 0 ? Math.min(parsed, 100) : 1;
    void props.onSaveAdmission(draftMode(), quota);
  }

  function keydown(event: KeyboardEvent) {
    const list = tabs();
    const current = list.indexOf(activeTab());
    let next: number | undefined;
    if (event.key === "ArrowRight") next = (current + 1) % list.length;
    else if (event.key === "ArrowLeft") next = (current - 1 + list.length) % list.length;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = list.length - 1;
    if (next === undefined) return;
    event.preventDefault();
    const nextTab = list[next];
    if (nextTab === undefined) return;
    props.onTab(nextTab);
    adminTabsElement?.querySelectorAll<HTMLButtonElement>('[role="tab"]')[next]?.focus();
  }

  const admissionCard = () => (
    <section class="host__card" aria-labelledby="host-admin-admission-title">
      <h2 id="host-admin-admission-title">{t("host.admin.admission.title")}</h2>
      <p class="host__muted">{t("host.admin.admission.hint")}</p>
      <form class="host__admission-form" onSubmit={submitAdmission}>
        <div class="field host__admission-field">
          <span class="field__label">{t("host.admin.admission.mode")}</span>
          <SegmentedControl<RegistrationMode>
            label={t("host.admin.admission.mode")}
            value={draftMode()}
            disabled={props.busy}
            items={[
              { value: "invite_only", label: t("host.admin.admission.inviteOnly") },
              { value: "open", label: t("host.admin.admission.open") },
            ]}
            onChange={setDraftMode}
          />
        </div>
        <Show when={!props.singleSpace && draftMode() === "open"}>
          <label class="field host__admission-quota">
            <span class="field__label">{t("host.admin.admission.quota")}</span>
            <input
              class="input"
              type="number"
              min={0}
              max={100}
              value={draftQuota()}
              disabled={props.busy}
              onInput={(event) => setDraftQuota(event.currentTarget.value)}
            />
          </label>
        </Show>
        <button class="btn btn--primary" type="submit" disabled={props.busy}>
          {t("host.admin.admission.save")}
        </button>
      </form>
    </section>
  );

  return (
    <section class="host__admin" aria-busy={props.busy ? "true" : "false"}>
      <PageHeader
        variant="inline"
        measure="full"
        class="host__admin-head"
        title={t("host.admin.title")}
        sub={
          <p class="host__muted">
            {t(props.singleSpace ? "host.admin.hint.single" : "host.admin.hint")}
          </p>
        }
        actions={
          <a class="btn btn--quiet" href="/">
            {t(props.singleSpace ? "host.admin.backToSpace" : "host.admin.back")}
          </a>
        }
      />

      <Show when={props.emailVerification && !props.accountEmailVerified}>
        <div class="banner" role="status">
          <div class="banner__text">
            <strong>{t("host.admin.verify.title")}</strong>
            <p class="host__muted">{t("host.admin.verify.hint")}</p>
          </div>
          <Show when={!props.singleSpace}>
            <a class="btn btn--quiet" href="/account">
              {t("host.admin.verify.action")}
            </a>
          </Show>
        </div>
      </Show>

      <TabBar
        ref={(element) => {
          adminTabsElement = element;
        }}
        class="host__tabs"
        label={t("host.admin.tabs_label")}
        onKeyDown={keydown}
      >
        <For each={tabs()}>
          {(tab) => (
            <button
              class="tab-pill"
              type="button"
              role="tab"
              id={`host-admin-tab-${tab}`}
              aria-selected={activeTab() === tab ? "true" : "false"}
              aria-controls={`host-admin-panel-${tab}`}
              tabindex={activeTab() === tab ? 0 : -1}
              onClick={() => props.onTab(tab)}
            >
              {t(adminTabKeys[tab])}
            </button>
          )}
        </For>
      </TabBar>

      <Show when={!props.singleSpace && activeTab() === "invitations"}>
        <div
          id="host-admin-panel-invitations"
          class="host__admin-stack"
          role="tabpanel"
          aria-labelledby="host-admin-tab-invitations"
          tabindex={0}
        >
          {admissionCard()}
          <section class="host__section host__operator">
            <h2>{t("host.admin.invitations.title")}</h2>
            <p class="host__muted">{t("host.admin.invitations.hint")}</p>
            {props.invitationControls()}
          </section>
        </div>
      </Show>

      <Show when={props.singleSpace && activeTab() === "access"}>
        <div
          id="host-admin-panel-access"
          class="host__admin-stack"
          role="tabpanel"
          aria-labelledby="host-admin-tab-access"
          tabindex={0}
        >
          {admissionCard()}
        </div>
      </Show>

      <Show when={activeTab() === "accounts"}>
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
                      <Show when={!props.singleSpace}>
                        <th scope="col">{t("host.admin.accounts.quota")}</th>
                      </Show>
                      <th scope="col">{t("host.admin.accounts.action")}</th>
                    </tr>
                  </thead>
                  <tbody>
                    <For each={props.adminAccounts}>
                      {(entry) => {
                        const resuming = entry.status === "disabled";
                        const identifier = entry.email ?? entry.username ?? "";
                        return (
                          <tr>
                            <td data-label={t("host.admin.accounts.id")}>
                              <code class="host__id">{entry.id}</code>
                            </td>
                            <td data-label={t("host.admin.accounts.email")}>
                              <span class="host__email">{identifier}</span>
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
                              <div>
                                <StatePill
                                  class="host__status"
                                  state={
                                    entry.status === "active"
                                      ? "connected"
                                      : entry.status === "disabled" || entry.status === "deleted"
                                        ? "failed"
                                        : "idle"
                                  }
                                  label={statusLabel(entry.status)}
                                />
                                <Show when={entry.has_authenticator === true}>
                                  <span class="host__account-auth">
                                    {t("host.admin.accounts.authenticator_on")}
                                  </span>
                                </Show>
                              </div>
                            </td>
                            <Show when={!props.singleSpace}>
                              <td data-label={t("host.admin.accounts.quota")}>
                                {entry.space_quota}
                              </td>
                            </Show>
                            <td data-label={t("host.admin.accounts.action")}>
                              <div class="host__account-actions">
                                <Show
                                  when={props.protectedAccount(entry)}
                                  fallback={
                                    <Show
                                      when={
                                        entry.status === "active" || entry.status === "disabled"
                                      }
                                    >
                                      <InlineConfirm
                                        armed={props.armedAccount === entry.id}
                                        label={t(
                                          resuming
                                            ? "host.admin.accounts.resume"
                                            : "host.admin.accounts.disable",
                                        )}
                                        ariaLabel={t(
                                          resuming
                                            ? "host.admin.accounts.resume_aria"
                                            : "host.admin.accounts.disable_aria",
                                          { email: identifier },
                                        )}
                                        confirmLabel={t(
                                          resuming
                                            ? "host.admin.accounts.resume_armed"
                                            : "host.admin.accounts.disable_armed",
                                        )}
                                        hint={t(
                                          resuming
                                            ? "host.admin.accounts.resume_hint"
                                            : "host.admin.accounts.disable_hint",
                                          { email: identifier },
                                        )}
                                        tone={resuming ? "neutral" : "danger"}
                                        disabled={props.busy}
                                        fallback={() =>
                                          document.querySelector<HTMLElement>(
                                            `#host-admin-panel-${activeTab()}`,
                                          )
                                        }
                                        onArm={() => void props.toggleAccount(entry)}
                                        onCancel={props.onCancelAccount}
                                        onConfirm={() => props.toggleAccount(entry)}
                                      />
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
                                <Show
                                  when={
                                    entry.id !== props.accountId && entry.has_authenticator === true
                                  }
                                >
                                  <InlineConfirm
                                    armed={props.armedResetAuthenticator === entry.id}
                                    label={t("host.admin.accounts.reset_authenticator")}
                                    ariaLabel={t("host.admin.accounts.reset_authenticator_aria", {
                                      email: identifier,
                                    })}
                                    confirmLabel={t(
                                      "host.admin.accounts.reset_authenticator_armed",
                                    )}
                                    hint={t("host.admin.accounts.reset_authenticator_hint", {
                                      email: identifier,
                                    })}
                                    tone="neutral"
                                    disabled={props.busy}
                                    fallback={() =>
                                      document.querySelector<HTMLElement>(
                                        `#host-admin-panel-${activeTab()}`,
                                      )
                                    }
                                    onArm={() => void props.resetAccountAuthenticator(entry)}
                                    onCancel={props.onCancelResetAuthenticator}
                                    onConfirm={() => props.resetAccountAuthenticator(entry)}
                                  />
                                </Show>
                              </div>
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

      <Show when={activeTab() === "spaces"}>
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
                              <StatePill
                                class="host__status"
                                state={
                                  entry.status === "active"
                                    ? "connected"
                                    : entry.status === "disabled" || entry.status === "deleted"
                                      ? "failed"
                                      : "idle"
                                }
                                label={statusLabel(entry.status)}
                              />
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
                                    <InlineConfirm
                                      armed={props.armedSpace === entry.id}
                                      label={t(
                                        resuming
                                          ? "host.admin.spaces.resume"
                                          : "host.admin.spaces.disable",
                                      )}
                                      ariaLabel={t(
                                        resuming
                                          ? "host.admin.spaces.resume_aria"
                                          : "host.admin.spaces.disable_aria",
                                        { name: entry.name },
                                      )}
                                      confirmLabel={t(
                                        resuming
                                          ? "host.admin.spaces.resume_armed"
                                          : "host.admin.spaces.disable_armed",
                                      )}
                                      hint={t(
                                        resuming
                                          ? "host.admin.spaces.resume_hint"
                                          : "host.admin.spaces.disable_hint",
                                        { name: entry.name },
                                      )}
                                      tone={resuming ? "neutral" : "danger"}
                                      disabled={props.busy}
                                      fallback={() =>
                                        document.querySelector<HTMLElement>(
                                          `#host-admin-panel-${activeTab()}`,
                                        )
                                      }
                                      onArm={() => void props.toggleSpace(entry)}
                                      onCancel={props.onCancelSpace}
                                      onConfirm={() => props.toggleSpace(entry)}
                                    />
                                  </Show>
                                }
                              >
                                <div class="host__space-actions">
                                  <InlineConfirm
                                    armed={props.armedSpace === entry.id}
                                    label={t("host.admin.spaces.restore")}
                                    ariaLabel={t("host.admin.spaces.restore_aria", {
                                      name: entry.name,
                                    })}
                                    confirmLabel={t("host.admin.spaces.restore_armed")}
                                    hint={t("host.admin.spaces.restore_hint")}
                                    tone="neutral"
                                    disabled={props.busy}
                                    fallback={() =>
                                      document.querySelector<HTMLElement>(
                                        `#host-admin-panel-${activeTab()}`,
                                      )
                                    }
                                    onArm={() => void props.restoreSpace(entry)}
                                    onCancel={props.onCancelSpace}
                                    onConfirm={() => props.restoreSpace(entry)}
                                  />
                                  <InlineConfirm
                                    armed={props.armedReleaseAddress === entry.id}
                                    label={t("host.admin.spaces.release")}
                                    ariaLabel={t("host.admin.spaces.release_aria", {
                                      address: entry.address,
                                    })}
                                    confirmLabel={t("host.admin.spaces.release_armed")}
                                    hint={t("host.admin.spaces.release_hint", {
                                      address: entry.address,
                                    })}
                                    tone="danger"
                                    disabled={props.busy}
                                    fallback={() =>
                                      document.querySelector<HTMLElement>(
                                        `#host-admin-panel-${activeTab()}`,
                                      )
                                    }
                                    onArm={() => void props.releaseSpaceAddress(entry)}
                                    onCancel={props.onCancelReleaseAddress}
                                    onConfirm={() => props.releaseSpaceAddress(entry)}
                                  />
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
      <Show when={!props.singleSpace && activeTab() === "models"}>
        <AdminModelsTab billing={props.billing} busy={props.busy} />
      </Show>

      <Show when={!props.singleSpace && activeTab() === "credits"}>
        <AdminCreditsTab billing={props.billing} busy={props.busy} domain={props.domain} />
      </Show>

      <Show when={activeTab() === "system"}>
        <AdminSystemTab
          system={props.adminSystem}
          loading={props.loadingSystem === true}
          singleSpace={props.singleSpace === true}
          busy={props.busy}
          operatorEmail={props.operatorEmail}
          billing={props.billing}
          onTestMail={props.onTestMail}
        />
      </Show>
    </section>
  );
}
