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
import { activeAdminTab, adminTabs } from "../model/adminTabs";
import { invitationTime, statusLabel } from "../model/hostFormat";
import type {
  AdminAccount,
  AdminSpace,
  AdminSystemView,
  AdminTab,
  ConsoleAdminCapabilities,
} from "../model/hostTypes";
import AdminCreditsTab from "./AdminCreditsTab";
import AdminModelsTab from "./AdminModelsTab";
import AdminPluginsTab from "./AdminPluginsTab";
import AdminSystemTab from "./AdminSystemTab";

const adminTabKeys = {
  invitations: "console.admin.tabs.invitations",
  access: "console.admin.tabs.access",
  accounts: "console.admin.tabs.accounts",
  spaces: "console.admin.tabs.spaces",
  models: "console.admin.tabs.models",
  plugins: "console.admin.tabs.plugins",
  credits: "console.admin.tabs.credits",
  system: "console.admin.tabs.system",
} as const;

export interface AdminViewProps {
  /** The Administration capabilities the Control Plane reports. */
  capabilities: ConsoleAdminCapabilities;
  singleSpace?: boolean;
  adminTab: AdminTab;
  onTab: (tab: AdminTab) => void;
  /** Moves to Account & security inside the Console, without a page load. */
  onOpenAccount: () => void;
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

  // The capability bits, not the topology, decide which Administration
  // sections exist. Admission is its own tab only where Account invitations
  // do not carry it, which is the one-Space case.
  const tabs = (): AdminTab[] => adminTabs(props.capabilities);
  const activeTab = () => activeAdminTab(props.capabilities, props.adminTab);

  function submitAdmission(event: SubmitEvent) {
    event.preventDefault();
    const parsed = Number.parseInt(draftQuota(), 10);
    const quota = Number.isFinite(parsed) && parsed >= 0 ? Math.min(parsed, 100) : 1;
    void props.onSaveAdmission(draftMode(), quota);
  }

  const admissionCard = () => (
    <section class="host__card" aria-labelledby="host-admin-admission-title">
      <h2 id="host-admin-admission-title">{t("console.admin.admission.title")}</h2>
      <p class="host__muted">{t("console.admin.admission.hint")}</p>
      <form class="host__admission-form" onSubmit={submitAdmission}>
        <div class="field host__admission-field">
          <span class="field__label">{t("console.admin.admission.mode")}</span>
          <SegmentedControl<RegistrationMode>
            label={t("console.admin.admission.mode")}
            value={draftMode()}
            disabled={props.busy}
            items={[
              { value: "invite_only", label: t("console.admin.admission.inviteOnly") },
              { value: "open", label: t("console.admin.admission.open") },
            ]}
            onChange={setDraftMode}
          />
        </div>
        <Show when={!props.singleSpace && draftMode() === "open"}>
          <label class="field host__admission-quota">
            <span class="field__label">{t("console.admin.admission.quota")}</span>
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
          {t("console.admin.admission.save")}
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
        title={t("console.admin.title")}
        sub={
          <p class="host__muted">
            {t(props.singleSpace ? "console.admin.hint.single" : "console.admin.hint")}
          </p>
        }
      />

      <Show when={props.emailVerification && !props.accountEmailVerified}>
        <div class="banner" role="status">
          <div class="banner__text">
            <strong>{t("console.admin.verify.title")}</strong>
            <p class="host__muted">{t("console.admin.verify.hint")}</p>
          </div>
          <a
            class="btn btn--quiet"
            href="/console/account"
            onClick={(event) => {
              if (
                event.button !== 0 ||
                event.metaKey ||
                event.ctrlKey ||
                event.altKey ||
                event.shiftKey
              ) {
                return;
              }
              event.preventDefault();
              props.onOpenAccount();
            }}
          >
            {t("console.admin.verify.action")}
          </a>
        </div>
      </Show>

      <TabBar class="host__tabs" label={t("console.admin.tabs_label")}>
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

      <Show when={activeTab() === "invitations"}>
        <div
          id="host-admin-panel-invitations"
          class="host__admin-stack"
          role="tabpanel"
          aria-labelledby="host-admin-tab-invitations"
          tabindex={0}
        >
          {admissionCard()}
          <section class="host__section host__operator">
            <h2>{t("console.admin.invitations.title")}</h2>
            <p class="host__muted">{t("console.admin.invitations.hint")}</p>
            {props.invitationControls()}
          </section>
        </div>
      </Show>

      <Show when={activeTab() === "access"}>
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
            <h2 id="host-admin-accounts-title">{t("console.admin.accounts.title")}</h2>
            <p class="host__muted">{t("console.admin.accounts.hint")}</p>
            <Show
              when={props.adminAccounts.length > 0}
              fallback={<p class="host__muted">{t("console.admin.accounts.empty")}</p>}
            >
              <div class="host__table-wrap">
                <table class="host__table">
                  <thead>
                    <tr>
                      <th scope="col">{t("console.admin.accounts.id")}</th>
                      <th scope="col">{t("console.admin.accounts.email")}</th>
                      <th scope="col">{t("console.admin.accounts.name")}</th>
                      <th scope="col">{t("console.admin.accounts.role")}</th>
                      <th scope="col">{t("console.admin.accounts.status")}</th>
                      <Show when={!props.singleSpace}>
                        <th scope="col">{t("console.admin.accounts.quota")}</th>
                      </Show>
                      <th scope="col">{t("console.admin.accounts.action")}</th>
                    </tr>
                  </thead>
                  <tbody>
                    <For each={props.adminAccounts}>
                      {(entry) => {
                        const resuming = entry.status === "disabled";
                        const identifier = entry.email ?? entry.username ?? "";
                        return (
                          <tr>
                            <td data-label={t("console.admin.accounts.id")}>
                              <code class="host__id">{entry.id}</code>
                            </td>
                            <td data-label={t("console.admin.accounts.email")}>
                              <span class="host__email">{identifier}</span>
                            </td>
                            <td data-label={t("console.admin.accounts.name")}>
                              {entry.display_name}
                            </td>
                            <td data-label={t("console.admin.accounts.role")}>
                              {t(
                                entry.is_operator
                                  ? "console.admin.role.operator"
                                  : "console.admin.role.account",
                              )}
                            </td>
                            <td data-label={t("console.admin.accounts.status")}>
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
                                    {t("console.admin.accounts.authenticator_on")}
                                  </span>
                                </Show>
                              </div>
                            </td>
                            <Show when={!props.singleSpace}>
                              <td data-label={t("console.admin.accounts.quota")}>
                                {entry.space_quota}
                              </td>
                            </Show>
                            <td data-label={t("console.admin.accounts.action")}>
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
                                            ? "console.admin.accounts.resume"
                                            : "console.admin.accounts.disable",
                                        )}
                                        ariaLabel={t(
                                          resuming
                                            ? "console.admin.accounts.resume_aria"
                                            : "console.admin.accounts.disable_aria",
                                          { email: identifier },
                                        )}
                                        confirmLabel={t(
                                          resuming
                                            ? "console.admin.accounts.resume_armed"
                                            : "console.admin.accounts.disable_armed",
                                        )}
                                        hint={t(
                                          resuming
                                            ? "console.admin.accounts.resume_hint"
                                            : "console.admin.accounts.disable_hint",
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
                                        ? "console.admin.accounts.protected_self"
                                        : "console.admin.accounts.protected",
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
                                    label={t("console.admin.accounts.reset_authenticator")}
                                    ariaLabel={t(
                                      "console.admin.accounts.reset_authenticator_aria",
                                      {
                                        email: identifier,
                                      },
                                    )}
                                    confirmLabel={t(
                                      "console.admin.accounts.reset_authenticator_armed",
                                    )}
                                    hint={t("console.admin.accounts.reset_authenticator_hint", {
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
            <h2 id="host-admin-spaces-title">{t("console.admin.spaces.title")}</h2>
            <p class="host__muted">{t("console.admin.spaces.hint")}</p>
            <Show
              when={props.adminSpaces.length > 0}
              fallback={<p class="host__muted">{t("console.admin.spaces.empty")}</p>}
            >
              <div class="host__table-wrap">
                <table class="host__table">
                  <thead>
                    <tr>
                      <th scope="col">{t("console.admin.spaces.id")}</th>
                      <th scope="col">{t("console.admin.spaces.address")}</th>
                      <th scope="col">{t("console.admin.spaces.name")}</th>
                      <th scope="col">{t("console.admin.spaces.owner")}</th>
                      <th scope="col">{t("console.admin.spaces.status")}</th>
                      <th scope="col">{t("console.admin.spaces.action")}</th>
                    </tr>
                  </thead>
                  <tbody>
                    <For each={props.adminSpaces}>
                      {(entry) => {
                        const resuming = entry.status === "disabled";
                        return (
                          <tr>
                            <td data-label={t("console.admin.spaces.id")}>
                              <code class="host__id">{entry.id}</code>
                            </td>
                            <td data-label={t("console.admin.spaces.address")}>
                              <span class="host__address">
                                {entry.address}.{props.domain}
                              </span>
                            </td>
                            <td data-label={t("console.admin.spaces.name")}>{entry.name}</td>
                            <td data-label={t("console.admin.spaces.owner")}>
                              <span class="host__email">{entry.owner_email}</span>
                            </td>
                            <td data-label={t("console.admin.spaces.status")}>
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
                                  {t("console.admin.spaces.delete_time", {
                                    time: invitationTime(entry.deleted_at ?? 0),
                                  })}
                                </span>
                              </Show>
                            </td>
                            <td data-label={t("console.admin.spaces.action")}>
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
                                          ? "console.admin.spaces.resume"
                                          : "console.admin.spaces.disable",
                                      )}
                                      ariaLabel={t(
                                        resuming
                                          ? "console.admin.spaces.resume_aria"
                                          : "console.admin.spaces.disable_aria",
                                        { name: entry.name },
                                      )}
                                      confirmLabel={t(
                                        resuming
                                          ? "console.admin.spaces.resume_armed"
                                          : "console.admin.spaces.disable_armed",
                                      )}
                                      hint={t(
                                        resuming
                                          ? "console.admin.spaces.resume_hint"
                                          : "console.admin.spaces.disable_hint",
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
                                    label={t("console.admin.spaces.restore")}
                                    ariaLabel={t("console.admin.spaces.restore_aria", {
                                      name: entry.name,
                                    })}
                                    confirmLabel={t("console.admin.spaces.restore_armed")}
                                    hint={t("console.admin.spaces.restore_hint")}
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
                                    label={t("console.admin.spaces.release")}
                                    ariaLabel={t("console.admin.spaces.release_aria", {
                                      address: entry.address,
                                    })}
                                    confirmLabel={t("console.admin.spaces.release_armed")}
                                    hint={t("console.admin.spaces.release_hint", {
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
      <Show when={activeTab() === "models"}>
        <AdminModelsTab billing={props.billing} busy={props.busy} />
      </Show>

      <Show when={activeTab() === "plugins"}>
        <AdminPluginsTab busy={props.busy} />
      </Show>

      <Show when={activeTab() === "credits"}>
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
