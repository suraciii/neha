//! Operator System tab: server runtime status, mail test, and Standalone Hosted Compute.

import { createEffect, createSignal, For, Show, untrack } from "solid-js";
import { hostEndpoints } from "@/generated/endpoints";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import { Field, Input } from "@/shared/ui/Field";
import { LoadingState } from "@/shared/ui/Spinner";
import { TabPanel } from "@/shared/ui/TabBar";
import type { AdminBillingController } from "../model/adminBillingActions";
import type { AdminSystemView } from "../model/hostTypes";
import HostedComputeCard from "./HostedComputeCard";

export interface AdminSystemTabProps {
  system: AdminSystemView | null;
  loading: boolean;
  singleSpace: boolean;
  busy: boolean;
  operatorEmail?: string | null;
  billing: AdminBillingController;
  onTestMail: (to: string) => Promise<boolean>;
}

function deploymentModeLabel(mode: AdminSystemView["deployment_mode"]): string {
  switch (mode) {
    case "local":
      return t("console.admin.system.mode.local");
    case "standalone":
      return t("console.admin.system.mode.standalone");
    case "cluster":
      return t("console.admin.system.mode.cluster");
  }
}

type ClientPlatform = NonNullable<AdminSystemView["client_downloads"]>["platforms"][number];

function platformLabel(slot: ClientPlatform): string | null {
  switch (slot) {
    case "macos_arm64":
      return t("console.admin.system.clientApps.platform.macosArm");
    case "windows_x64":
      return t("console.admin.system.clientApps.platform.windows");
    case "android":
      return t("console.admin.system.clientApps.platform.android");
    default:
      return null;
  }
}

function addressModeLabel(mode: AdminSystemView["address_mode"]): string {
  return mode === "subdomain"
    ? t("console.admin.system.topology.subdomain")
    : t("console.admin.system.topology.singleOrigin");
}

function databaseLabel(backend: string): string {
  if (backend === "postgres") return "PostgreSQL";
  if (backend === "sqlite") return "SQLite";
  return backend;
}

function storageLabel(backend: string): string {
  if (backend === "s3") return "S3";
  if (backend === "local") return t("console.admin.system.storage.local");
  return backend;
}

export default function AdminSystemTab(props: AdminSystemTabProps) {
  const [mailTo, setMailTo] = createSignal(untrack(() => props.operatorEmail ?? ""));

  createEffect(
    () => props.operatorEmail,
    (email) => {
      if (email) setMailTo((current) => (current.trim() === "" ? email : current));
    },
  );

  async function submitMailTest(event: SubmitEvent) {
    event.preventDefault();
    if (mailTo().trim() === "") return;
    await props.onTestMail(mailTo());
  }

  const mailSummary = (sys: AdminSystemView) => {
    if (!sys.mail_configured) return t("console.admin.system.notConfigured");
    const transport = (sys.mail_transport ?? "").toUpperCase();
    return sys.mail_from ? `${transport} · ${sys.mail_from}` : transport;
  };

  const workersSummary = (sys: AdminSystemView) => {
    if (!sys.workers_enabled) return t("console.admin.system.disabled");
    return sys.workers_always_on
      ? t("console.admin.system.workers.alwaysOn")
      : t("console.admin.system.enabled");
  };

  // What the Deployment distributes to browsers and phones. It names the
  // source and the ready platforms only: where the files live is the host's
  // business, and the Console never learns a path.
  const clientAppsSummary = (sys: AdminSystemView) => {
    const status = sys.client_downloads;
    // An older Control Plane does not report the field at all, which is not
    // the same thing as an Operator who turned distribution off.
    if (status === undefined) {
      return t("console.admin.system.clientApps.reported");
    }
    if (status.disabled) {
      return t("console.admin.system.clientApps.disabled");
    }
    // A Control Plane that answers with the unknown source is not an Operator's
    // off switch: it simply did not say which source it uses.
    if (status.source === "unknown") {
      return t("console.admin.system.clientApps.unknown");
    }
    const source =
      status.source === "hosted"
        ? t("console.admin.system.clientApps.hosted")
        : status.source === "mirror"
          ? t("console.admin.system.clientApps.mirror")
          : t("console.admin.system.clientApps.official");
    const parts = [source];
    if (status.version) parts.push(`v${status.version}`);
    // Name the ready slots. Every slot means the whole set, so it reads as one
    // phrase rather than a list that repeats every platform.
    const labels = status.platforms
      .map((slot) => platformLabel(slot))
      .filter((label): label is string => label !== null);
    if (labels.length === 0) {
      parts.push(t("console.admin.system.clientApps.none"));
    } else if (labels.length === 3) {
      parts.push(t("console.admin.system.clientApps.platforms"));
    } else {
      parts.push(labels.join(" · "));
    }
    return parts.join(" · ");
  };

  const authSummary = (sys: AdminSystemView) => {
    const methods: string[] = [];
    if (!sys.require_email) methods.push(t("console.admin.system.auth.usernameOnly"));
    if (sys.password_login) methods.push(t("console.admin.system.auth.password"));
    if (sys.passkey_enabled) methods.push(t("console.admin.system.auth.passkeys"));
    for (const provider of sys.external_providers) methods.push(provider.display_name);
    return methods.length > 0 ? methods.join(" · ") : t("console.admin.system.notConfigured");
  };

  const oauthCallbacks = (sys: AdminSystemView) => {
    const base = sys.origin.replace(/\/+$/, "");
    return sys.external_providers.map(
      (provider) =>
        `${provider.display_name}: ${base}${hostEndpoints.oauthByProviderCallback(provider.id)}`,
    );
  };

  return (
    <TabPanel
      id="host-admin-panel-system"
      class="host__admin-stack"
      labelledBy="host-admin-tab-system"
    >
      <Show when={props.singleSpace && props.system?.workers_enabled}>
        <HostedComputeCard
          unit="usd"
          rateMicroUsdPerHour={
            props.billing.deploymentConfig()?.hosted_compute_rate_micro_usd_per_hour ?? 0
          }
          paused={props.billing.deploymentConfig()?.hosted_compute_paused === true}
          busy={props.busy}
          armedPause={props.billing.armedComputePause()}
          onSaveRate={props.billing.saveHostedComputeRate}
          onTogglePause={props.billing.toggleHostedComputePaused}
          onCancelPause={() => props.billing.setArmedComputePause(false)}
        />
      </Show>

      <section class="host__card" aria-labelledby="host-admin-mail-title">
        <h2 id="host-admin-mail-title">{t("console.admin.system.mail.title")}</h2>
        <Show
          when={props.system?.mail_configured}
          fallback={<p class="host__muted">{t("console.admin.system.mail.unconfigured")}</p>}
        >
          <p class="host__muted">{t("console.admin.system.mail.hint")}</p>
          <form class="host__admission-form" onSubmit={(event) => void submitMailTest(event)}>
            <Field label={t("console.admin.system.mail.recipient")} class="host__admission-field">
              <Input
                type="email"
                name="test_mail_to"
                autocomplete="email"
                placeholder="operator@example.com"
                value={mailTo()}
                disabled={props.busy}
                onInput={(event) => setMailTo(event.currentTarget.value)}
              />
            </Field>
            <Button variant="primary" type="submit" disabled={props.busy || mailTo().trim() === ""}>
              {t("console.admin.system.mail.send")}
            </Button>
          </form>
        </Show>
      </section>

      <section class="host__card" aria-labelledby="host-admin-system-title">
        <h2 id="host-admin-system-title">{t("console.admin.system.title")}</h2>
        <p class="host__muted">{t("console.admin.system.hint")}</p>
        <Show when={props.loading && props.system === null}>
          <LoadingState label={t("common.loading")} />
        </Show>
        <Show when={props.system}>
          {(sys) => (
            <dl class="host__system-grid">
              <div class="host__system-item">
                <dt>{t("console.admin.system.version")}</dt>
                <dd class="mono">
                  v{sys().version} ·{" "}
                  {t("console.admin.system.schema", { version: sys().schema_version })}
                </dd>
              </div>
              <div class="host__system-item">
                <dt>{t("console.admin.system.mode")}</dt>
                <dd>
                  {deploymentModeLabel(sys().deployment_mode)} ·{" "}
                  {addressModeLabel(sys().address_mode)}
                </dd>
              </div>
              <div class="host__system-item">
                <dt>{t("console.admin.system.origin")}</dt>
                <dd class="mono">{sys().origin}</dd>
              </div>
              <div class="host__system-item">
                <dt>{t("console.admin.system.database")}</dt>
                <dd>{databaseLabel(sys().database_backend)}</dd>
              </div>
              <div class="host__system-item">
                <dt>{t("console.admin.system.storage")}</dt>
                <dd>{storageLabel(sys().storage_backend)}</dd>
              </div>
              <div class="host__system-item">
                <dt>{t("console.admin.system.clientApps")}</dt>
                <dd>{clientAppsSummary(sys())}</dd>
              </div>
              <div class="host__system-item">
                <dt>{t("console.admin.system.auth")}</dt>
                <dd>{authSummary(sys())}</dd>
              </div>
              <Show when={sys().external_providers.length > 0}>
                <div class="host__system-item">
                  <dt>{t("console.admin.system.oauthCallbacks")}</dt>
                  <dd class="mono">
                    <For each={oauthCallbacks(sys())}>{(callback) => <div>{callback}</div>}</For>
                  </dd>
                </div>
              </Show>
              <Show when={!props.singleSpace && sys().initial_credit_invited_only}>
                <div class="host__system-item">
                  <dt>{t("console.admin.system.initialCreditPolicy")}</dt>
                  <dd>{t("console.admin.system.initialCreditPolicy.invitedOnly")}</dd>
                </div>
              </Show>
              <div class="host__system-item">
                <dt>{t("console.admin.system.mail")}</dt>
                <dd>{mailSummary(sys())}</dd>
              </div>
              <div class="host__system-item">
                <dt>{t("console.admin.system.workers")}</dt>
                <dd>{workersSummary(sys())}</dd>
              </div>
              <div class="host__system-item">
                <dt>{t("console.admin.system.egress")}</dt>
                <dd>
                  {sys().allow_private_endpoints
                    ? t("console.admin.system.egress.privateAllowed")
                    : t("console.admin.system.egress.publicOnly")}
                  {" · "}
                  {sys().outbound_proxy_configured
                    ? t("console.admin.system.egress.proxyOn")
                    : t("console.admin.system.egress.direct")}
                </dd>
              </div>
              <Show when={!props.singleSpace}>
                <div class="host__system-item">
                  <dt>{t("console.admin.system.customDomains")}</dt>
                  <dd>
                    {sys().allow_custom_space_domains
                      ? t("console.admin.system.enabled")
                      : t("console.admin.system.disabled")}
                  </dd>
                </div>
              </Show>
              <Show when={!props.singleSpace && sys().max_spaces !== null}>
                <div class="host__system-item">
                  <dt>{t("console.admin.system.maxSpaces")}</dt>
                  <dd class="host__num">{sys().max_spaces}</dd>
                </div>
              </Show>
            </dl>
          )}
        </Show>
      </section>
    </TabPanel>
  );
}
