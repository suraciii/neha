//! The administrator view: invitations, accounts, and Spaces.

import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, createUniqueId, For, Show, untrack } from "solid-js";
import type { RegistrationMode } from "@/shared/api";
import { t } from "@/shared/i18n";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import { Field, Input } from "@/shared/ui/Field";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import PageHeader from "@/shared/ui/PageHeader";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import StatePill from "@/shared/ui/StatePill";
import TabBar, { Tab, TabPanel } from "@/shared/ui/TabBar";
import Tooltip from "@/shared/ui/Tooltip";
import {
  type AdminBillingController,
  activePublishedModels,
  hasEffectiveFreeDefaultModel,
} from "../model/adminBillingActions";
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
  setAccountQuota: (value: AdminAccount, quota: number) => Promise<boolean>;
  resetAccountAuthenticator: (value: AdminAccount) => Promise<void>;
  toggleSpace: (value: AdminSpace) => Promise<void>;
  restoreSpace: (value: AdminSpace) => Promise<void>;
  allowCustomSpaceDomains?: boolean;
  setSpaceDomain?: (value: AdminSpace, customHost: string | null) => Promise<boolean>;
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
  const [editingQuota, setEditingQuota] = createSignal<string | null>(null);
  const [quotaDraft, setQuotaDraft] = createSignal("");
  let quotaInput: HTMLInputElement | undefined;
  const [editingDomain, setEditingDomain] = createSignal<string | null>(null);
  const [domainDraft, setDomainDraft] = createSignal("");
  let domainInput: HTMLInputElement | undefined;

  function beginDomainEdit(entry: AdminSpace) {
    setEditingDomain(entry.id);
    setDomainDraft(entry.custom_host ?? "");
    queueMicrotask(() => domainInput?.focus());
  }

  function cancelDomainEdit() {
    setEditingDomain(null);
    setDomainDraft("");
  }

  async function saveDomain(entry: AdminSpace) {
    if (props.busy || !props.setSpaceDomain) return;
    if (await props.setSpaceDomain(entry, domainDraft())) cancelDomainEdit();
  }

  function spaceHostLabel(entry: AdminSpace): string {
    if (entry.url) {
      try {
        return new URL(entry.url).host;
      } catch {
        // Fall back to the raw hostname below.
      }
    }
    if (entry.custom_host) return entry.custom_host;
    return props.domain ? `${entry.address}.${props.domain}` : entry.address;
  }

  function parseQuotaDraft(value: string): number | null {
    const trimmed = value.trim();
    if (!/^\d+$/.test(trimmed)) return null;
    const parsed = Number(trimmed);
    return parsed >= 0 && parsed <= 100 ? parsed : null;
  }

  const quotaDraftValue = () => parseQuotaDraft(quotaDraft());

  function beginQuotaEdit(entry: AdminAccount) {
    setEditingQuota(entry.id);
    setQuotaDraft(String(entry.space_quota));
    queueMicrotask(() => quotaInput?.focus());
  }

  function cancelQuotaEdit() {
    setEditingQuota(null);
    setQuotaDraft("");
  }

  async function saveQuota(entry: AdminAccount) {
    const quota = quotaDraftValue();
    if (quota === null || props.busy) return;
    if (await props.setAccountQuota(entry, quota)) cancelQuotaEdit();
  }

  createEffect(
    () => props.adminTab,
    () => {
      cancelQuotaEdit();
      cancelDomainEdit();
    },
  );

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

  // Quiet readiness advisory on the Invitations tab so an Operator knows before
  // sharing links whether invited users will land directly on a working Primary
  // Bot or will be asked for an API key / credits.
  const inviteReadiness = () => {
    if (!props.capabilities.models || !props.billing.modelsLoaded()) return null;
    if (props.billing.deploymentConfig()?.managed_models_paused === true) {
      return "paused" as const;
    }
    const published = activePublishedModels(
      props.billing.adminModels(),
      props.billing.adminProviders(),
    );
    if (published.length === 0) return "no_models" as const;
    const hasFree = hasEffectiveFreeDefaultModel(
      props.billing.adminModels(),
      props.billing.adminProviders(),
    );
    const initialCredit = props.billing.deploymentConfig()?.default_initial_credit_micro_usd ?? 0;
    if (!hasFree && initialCredit === 0 && props.capabilities.credits) return "no_credits" as const;
    return null;
  };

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
        <Field label={t("console.admin.admission.mode")} class="host__admission-field">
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
        </Field>
        <Show when={props.singleSpace && draftMode() === "invite_only"}>
          <p class="host__muted">{t("console.admin.admission.inviteOnlySingleHint")}</p>
        </Show>
        <Show when={!props.singleSpace && draftMode() === "open"}>
          <Field label={t("console.admin.admission.quota")} class="host__admission-quota">
            <Input
              type="number"
              min={0}
              max={100}
              value={draftQuota()}
              disabled={props.busy}
              onInput={(event) => setDraftQuota(event.currentTarget.value)}
            />
          </Field>
        </Show>
        <Button variant="primary" type="submit" disabled={props.busy}>
          {t("console.admin.admission.save")}
        </Button>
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
        <Banner
          tone="info"
          role="status"
          class="host__verify-banner"
          action={
            <Button
              variant="quiet"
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
            </Button>
          }
        >
          <strong>{t("console.admin.verify.title")}</strong>
          <span class="host__muted">{t("console.admin.verify.hint")}</span>
        </Banner>
      </Show>

      <TabBar class="host__tabs" label={t("console.admin.tabs_label")}>
        <For each={tabs()}>
          {(tab) => (
            <Tab
              id={`host-admin-tab-${tab}`}
              controls={`host-admin-panel-${tab}`}
              selected={activeTab() === tab}
              onClick={() => props.onTab(tab)}
            >
              {t(adminTabKeys[tab])}
            </Tab>
          )}
        </For>
      </TabBar>

      <Show when={activeTab() === "invitations"}>
        <TabPanel
          id="host-admin-panel-invitations"
          class="host__admin-stack"
          labelledBy="host-admin-tab-invitations"
        >
          {admissionCard()}
          <section class="host__section host__operator">
            <h2>{t("console.admin.invitations.title")}</h2>
            <p class="host__muted">{t("console.admin.invitations.hint")}</p>
            <Show when={inviteReadiness()}>
              {(state) => (
                <div class="host__invite-readiness" role="status">
                  <p class="host__muted">
                    {t(
                      state() === "paused"
                        ? "console.admin.invitations.readinessPaused"
                        : state() === "no_models"
                          ? "console.admin.invitations.readinessNoModels"
                          : "console.admin.invitations.readinessNoCredits",
                    )}
                  </p>
                  <Button
                    variant="quiet"
                    size="sm"
                    onClick={() => props.onTab(state() === "no_credits" ? "credits" : "models")}
                  >
                    {t(
                      state() === "no_credits"
                        ? "console.admin.invitations.openCredits"
                        : "console.admin.invitations.openModels",
                    )}
                  </Button>
                </div>
              )}
            </Show>
            {props.invitationControls()}
          </section>
        </TabPanel>
      </Show>

      <Show when={activeTab() === "access"}>
        <TabPanel
          id="host-admin-panel-access"
          class="host__admin-stack"
          labelledBy="host-admin-tab-access"
        >
          {admissionCard()}
        </TabPanel>
      </Show>

      <Show when={activeTab() === "accounts"}>
        <TabPanel id="host-admin-panel-accounts" labelledBy="host-admin-tab-accounts">
          <section class="host__section" aria-labelledby="host-admin-accounts-title">
            <h2 id="host-admin-accounts-title">{t("console.admin.accounts.title")}</h2>
            <p class="host__muted">{t("console.admin.accounts.hint")}</p>
            <Show
              when={props.adminAccounts.length > 0}
              fallback={
                <EmptyState align="start" size="sm" title={t("console.admin.accounts.empty")} />
              }
            >
              <div class="host__table-wrap">
                <table class="host__table host__table--accounts">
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
                        const quotaErrorId = createUniqueId();
                        return (
                          <tr>
                            <td data-label={t("console.admin.accounts.id")}>
                              <Tooltip content={entry.id} describe={false}>
                                <code class="host__id host__account-id">{entry.id}</code>
                              </Tooltip>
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
                                <Show
                                  when={editingQuota() === entry.id}
                                  fallback={
                                    <div class="host__quota-value">
                                      <span>{entry.space_quota}</span>
                                      <IconButton
                                        icon="edit"
                                        size="sm"
                                        disabled={props.busy}
                                        label={t("console.admin.accounts.quota_edit_aria", {
                                          email: identifier,
                                        })}
                                        onClick={() => beginQuotaEdit(entry)}
                                      />
                                    </div>
                                  }
                                >
                                  <div class="host__quota-editor">
                                    <Input
                                      type="number"
                                      min={0}
                                      max={100}
                                      step="1"
                                      value={quotaDraft()}
                                      ref={(element) => {
                                        quotaInput = element;
                                      }}
                                      ariaLabel={t("console.admin.accounts.quota_input_aria", {
                                        email: identifier,
                                      })}
                                      ariaInvalid={quotaDraftValue() === null}
                                      ariaDescribedBy={
                                        quotaDraftValue() === null ? quotaErrorId : undefined
                                      }
                                      disabled={props.busy}
                                      onInput={(event) => setQuotaDraft(event.currentTarget.value)}
                                      onKeyDown={(event) => {
                                        if (event.key === "Enter") {
                                          event.preventDefault();
                                          void saveQuota(entry);
                                        } else if (event.key === "Escape") {
                                          event.preventDefault();
                                          cancelQuotaEdit();
                                        }
                                      }}
                                    />
                                    <Show when={quotaDraftValue() === null}>
                                      <span
                                        class="field__hint field__hint--warn"
                                        id={quotaErrorId}
                                        role="alert"
                                      >
                                        {t("console.admin.accounts.quota_range")}
                                      </span>
                                    </Show>
                                    <div class="host__quota-actions">
                                      <Button
                                        variant="quiet"
                                        size="sm"
                                        disabled={props.busy}
                                        onClick={cancelQuotaEdit}
                                      >
                                        {t("common.cancel")}
                                      </Button>
                                      <Button
                                        variant="primary"
                                        size="sm"
                                        disabled={props.busy || quotaDraftValue() === null}
                                        onClick={() => void saveQuota(entry)}
                                      >
                                        {t("common.save")}
                                      </Button>
                                    </div>
                                  </div>
                                </Show>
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
        </TabPanel>
      </Show>

      <Show when={activeTab() === "spaces"}>
        <TabPanel id="host-admin-panel-spaces" labelledBy="host-admin-tab-spaces">
          <section class="host__section" aria-labelledby="host-admin-spaces-title">
            <h2 id="host-admin-spaces-title">{t("console.admin.spaces.title")}</h2>
            <p class="host__muted">{t("console.admin.spaces.hint")}</p>
            <Show
              when={props.adminSpaces.length > 0}
              fallback={
                <EmptyState align="start" size="sm" title={t("console.admin.spaces.empty")} />
              }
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
                              <Show
                                when={editingDomain() === entry.id}
                                fallback={
                                  <div class="host__billing-model">
                                    <span class="host__address">{spaceHostLabel(entry)}</span>
                                    <Show when={entry.custom_host}>
                                      <span class="host__muted mono">{entry.address}</span>
                                    </Show>
                                  </div>
                                }
                              >
                                <form
                                  class="host__quota-form"
                                  onSubmit={(event) => {
                                    event.preventDefault();
                                    void saveDomain(entry);
                                  }}
                                >
                                  <Input
                                    ref={(element) => {
                                      domainInput = element;
                                    }}
                                    class="mono"
                                    value={domainDraft()}
                                    placeholder={t("console.admin.spaces.domain_placeholder")}
                                    autocomplete="off"
                                    autocapitalize="off"
                                    spellcheck={false}
                                    disabled={props.busy}
                                    onInput={(event) => setDomainDraft(event.currentTarget.value)}
                                  />
                                  <p class="host__muted">
                                    {t("console.admin.spaces.domain_hint", {
                                      fallback: props.domain
                                        ? `${entry.address}.${props.domain}`
                                        : entry.address,
                                    })}
                                  </p>
                                  <div class="host__space-actions">
                                    <Button
                                      variant="quiet"
                                      type="button"
                                      disabled={props.busy}
                                      onClick={cancelDomainEdit}
                                    >
                                      {t("common.cancel")}
                                    </Button>
                                    <Button variant="primary" type="submit" disabled={props.busy}>
                                      {t("console.admin.spaces.domain_save")}
                                    </Button>
                                  </div>
                                </form>
                              </Show>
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
                                  <div class="host__space-actions">
                                    <Show
                                      when={
                                        (props.allowCustomSpaceDomains === true ||
                                          Boolean(entry.custom_host)) &&
                                        !props.singleSpace &&
                                        props.setSpaceDomain !== undefined &&
                                        editingDomain() !== entry.id
                                      }
                                    >
                                      <Button
                                        variant="quiet"
                                        disabled={props.busy}
                                        ariaLabel={t("console.admin.spaces.domain_aria", {
                                          name: entry.name,
                                        })}
                                        onClick={() => beginDomainEdit(entry)}
                                      >
                                        {t("console.admin.spaces.domain")}
                                      </Button>
                                    </Show>
                                    <Show
                                      when={
                                        entry.status === "active" || entry.status === "disabled"
                                      }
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
                                  </div>
                                }
                              >
                                <div class="host__space-actions">
                                  <Show
                                    when={
                                      Boolean(entry.custom_host) &&
                                      !props.singleSpace &&
                                      props.setSpaceDomain !== undefined &&
                                      editingDomain() !== entry.id
                                    }
                                  >
                                    <Button
                                      variant="quiet"
                                      disabled={props.busy}
                                      ariaLabel={t("console.admin.spaces.domain_aria", {
                                        name: entry.name,
                                      })}
                                      onClick={() => beginDomainEdit(entry)}
                                    >
                                      {t("console.admin.spaces.domain")}
                                    </Button>
                                  </Show>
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
        </TabPanel>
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
