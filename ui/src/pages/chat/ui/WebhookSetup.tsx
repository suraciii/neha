// The per-row Webhook setup panel: where the endpoint address, the one-time
// access secret, the authentication mode, and the inline test request live.
// Only the Automation's creator and the Bot's owner open it, and only while
// the Space's `webhook_triggers` flag is on.

import { createEffect, createSignal, Show } from "solid-js";
import { spaceEndpoints } from "@/generated/endpoints";
import type {
  AutomationFireResult,
  AutomationView,
  Bot,
  Commands,
  WebhookAuthMode,
  WebhookReachability,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import CodeBlock from "@/shared/ui/CodeBlock";
import CommandSnippet from "@/shared/ui/CommandSnippet";
import CopyableValue from "@/shared/ui/CopyableValue";
import Disclosure from "@/shared/ui/Disclosure";
import { Field, Textarea } from "@/shared/ui/Field";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import "./WebhookSetup.css";

export interface WebhookSetupProps {
  id?: string;
  work: AutomationView;
  commands: Commands;
  bot?: Bot;
  reachability: WebhookReachability;
  baseOrigin: string | null;
  secretConfigured: boolean;
  onSecretConfigured: (authMode: WebhookAuthMode) => void;
  onWorkChanged: (work: AutomationView) => Promise<void> | void;
  onOpenBot?: (bot: Bot) => void;
  onOpenRemoteAccess?: () => void;
  onClose: () => void;
}

function webhookUrl(
  workId: string,
  reachability: WebhookReachability,
  baseOrigin: string | null,
): string | null {
  if ((reachability !== "public" && reachability !== "relay") || !baseOrigin) return null;
  return `${baseOrigin.replace(/\/+$/, "")}${spaceEndpoints.hooksByAutomationId(workId)}`;
}

function authModeLabel(mode: WebhookAuthMode): string {
  return t(
    mode === "bearer" ? "automations.webhook.auth.bearer" : "automations.webhook.auth.standard",
  );
}

function exampleRequest(url: string, mode: WebhookAuthMode): string {
  if (mode === "standard_webhooks") {
    return `curl -X POST "${url}" \\
  -H "webhook-id: <webhook-id>" \\
  -H "webhook-timestamp: <unix-seconds>" \\
  -H "webhook-signature: v1,<signature>" \\
  -H "Content-Type: application/json" \\
  -d '{"message":"Deploy finished"}'`;
  }
  return `curl -X POST "${url}" \\
  -H "Authorization: Bearer <secret>" \\
  -H "Content-Type: application/json" \\
  -d '{"message":"Deploy finished"}'`;
}

function testResultText(result: AutomationFireResult): string {
  if ("outcome" in result) {
    if (result.outcome.kind === "started") return t("automations.webhook.test.started");
    if (result.outcome.kind === "checked") return t("bot.automation.outcome.checked");
    const reason = t(`bot.automation.skip.${result.outcome.reason}`);
    return t("automations.webhook.test.skipped", { reason });
  }
  if (result.status === "deduplicated") return t("automations.webhook.test.deduplicated");
  return t("automations.webhook.test.queued");
}

export default function WebhookSetup(props: WebhookSetupProps) {
  const [secret, setSecret] = createSignal<string | null>(null);
  const [secretBusy, setSecretBusy] = createSignal(false);
  const [rotateArmed, setRotateArmed] = createSignal(false);
  const [authSwitchArmed, setAuthSwitchArmed] = createSignal(false);
  const [authBusy, setAuthBusy] = createSignal(false);
  const [testPayload, setTestPayload] = createSignal("");
  const [testing, setTesting] = createSignal(false);
  const [testResult, setTestResult] = createSignal<AutomationFireResult | null>(null);
  const [error, setError] = createSignal<string | null>(null);

  const authMode = (): WebhookAuthMode =>
    props.work.trigger.kind === "webhook" ? props.work.trigger.auth_mode : "bearer";
  const otherMode = (): WebhookAuthMode =>
    authMode() === "bearer" ? "standard_webhooks" : "bearer";
  const endpoint = () => webhookUrl(props.work.work, props.reachability, props.baseOrigin);
  const localCommand = () => `neha automation fire ${props.work.work} --text "..."`;
  const busy = () => secretBusy() || authBusy() || testing();

  let previousWork: string | undefined;
  createEffect(
    () => props.work.work,
    (work) => {
      if (previousWork !== undefined && work !== previousWork) {
        setSecret(null);
        setSecretBusy(false);
        setRotateArmed(false);
        setAuthSwitchArmed(false);
        setAuthBusy(false);
        setTestPayload("");
        setTesting(false);
        setTestResult(null);
        setError(null);
      }
      previousWork = work;
    },
  );

  // A mode changed elsewhere invalidates any one-time secret still on screen.
  let previousMode: WebhookAuthMode | undefined;
  createEffect(
    () => authMode(),
    (mode) => {
      if (previousMode !== undefined && previousMode !== mode) {
        setSecret(null);
        setRotateArmed(false);
        setAuthSwitchArmed(false);
        setTestResult(null);
      }
      previousMode = mode;
    },
  );

  async function issueSecret(rotate: boolean): Promise<void> {
    if (busy()) return;
    setSecretBusy(true);
    setError(null);
    try {
      const answer = await props.commands.command("automation_webhook_secret_generate", {
        work: props.work.work,
        rotate,
      });
      setSecret(answer.secret);
      setRotateArmed(false);
      props.onSecretConfigured(answer.auth_mode);
    } catch (reason) {
      setError(messageFor(reason));
    } finally {
      setSecretBusy(false);
    }
  }

  async function switchAuthMode(): Promise<void> {
    if (busy()) return;
    const next = otherMode();
    setAuthBusy(true);
    setError(null);
    // The old secret stops working once the mode changes; never leave it on
    // screen while that write is in flight.
    setSecret(null);
    setTestResult(null);
    try {
      const answer = await props.commands.command("automation_update", {
        work: props.work.work,
        trigger: { kind: "webhook", auth_mode: next },
      });
      setAuthSwitchArmed(false);
      await props.onWorkChanged(answer.work);
    } catch (reason) {
      setError(messageFor(reason));
    } finally {
      setAuthBusy(false);
    }
  }

  async function sendTest(): Promise<void> {
    const payload = testPayload();
    if (busy() || payload.trim() === "") return;
    setTesting(true);
    setError(null);
    setTestResult(null);
    try {
      const answer = await props.commands.command("automation_webhook_test", {
        work: props.work.work,
        payload,
      });
      setTestResult(answer);
    } catch (reason) {
      setError(messageFor(reason));
    } finally {
      setTesting(false);
    }
  }

  function closePanel(): void {
    setSecret(null);
    setTestPayload("");
    setTestResult(null);
    setError(null);
    props.onClose();
  }

  return (
    <section
      id={props.id}
      class="automations-page__webhook"
      data-automations-webhook={props.work.work}
      aria-label={t("automations.webhook.setup")}
    >
      <div class="automations-page__webhook-head">
        <h3>{t("automations.webhook.setup")}</h3>
        <IconButton
          icon="x"
          variant="quiet"
          size="sm"
          label={t("automations.webhook.close")}
          onClick={closePanel}
        />
      </div>
      <Show when={error()}>{(message) => <Banner tone="error">{message()}</Banner>}</Show>

      <section class="automations-page__webhook-section">
        <h4>{t("automations.webhook.endpoint")}</h4>
        <Show
          when={endpoint()}
          fallback={
            <>
              <p class="automations-page__webhook-label">{t("automations.webhook.localCommand")}</p>
              <CommandSnippet command={localCommand()} />
              <p class="automations-page__webhook-hint">{t("automations.webhook.localHint")}</p>
              <Show when={props.onOpenRemoteAccess}>
                <Button variant="link" onClick={() => props.onOpenRemoteAccess?.()}>
                  {t("automations.webhook.remoteAccess")}
                </Button>
              </Show>
              <Show when={!props.onOpenRemoteAccess}>
                <p class="automations-page__webhook-note">{t("action.remoteAccess.desktopOnly")}</p>
              </Show>
            </>
          }
        >
          {(url) => (
            <>
              <CopyableValue
                value={url()}
                copyLabel={t("automations.webhook.endpoint.copy")}
                copiedLabel={t("automations.webhook.endpoint.copied")}
                failedLabel={t("automations.webhook.endpoint.copyFailed")}
              />
              <Show when={props.reachability === "relay"}>
                <p class="automations-page__webhook-hint">{t("automations.webhook.relayHint")}</p>
              </Show>
            </>
          )}
        </Show>
      </section>

      <Show when={endpoint()}>
        {(url) => (
          <CodeBlock
            class="automations-page__webhook-example"
            code={exampleRequest(url(), authMode())}
            label={t("automations.webhook.example.title")}
            language="curl"
            wrap
            copyLabel={t("automations.webhook.example.copy")}
            copiedLabel={t("automations.webhook.example.copied")}
            failedLabel={t("automations.webhook.example.copyFailed")}
          />
        )}
      </Show>

      <section class="automations-page__webhook-section">
        <h4>{t("automations.webhook.secret.title")}</h4>
        <p class="automations-page__webhook-hint">{t("automations.webhook.secret.hint")}</p>
        <Show
          when={props.secretConfigured}
          fallback={
            <Button
              variant="primary"
              loading={secretBusy()}
              disabled={busy()}
              onClick={() => void issueSecret(false)}
            >
              {t("automations.webhook.secret.generate")}
            </Button>
          }
        >
          <div class="automations-page__webhook-secret-row">
            <p class="automations-page__webhook-state">
              {t("automations.webhook.secret.configured")}
            </p>
            <InlineConfirm
              armed={rotateArmed()}
              label={t("automations.webhook.secret.rotate")}
              confirmLabel={t("automations.webhook.secret.rotateConfirm")}
              hint={t("automations.webhook.secret.rotateHint")}
              disabled={busy()}
              working={secretBusy()}
              onArm={() => setRotateArmed(true)}
              onCancel={() => setRotateArmed(false)}
              onConfirm={() => issueSecret(true)}
            />
          </div>
        </Show>
        <Show when={secret()}>
          {(value) => (
            <div class="automations-page__webhook-onetime" data-webhook-secret={props.work.work}>
              <Banner tone="info">{t("automations.webhook.secret.oneTime")}</Banner>
              <CopyableValue
                value={value()}
                copyLabel={t("automations.webhook.secret.copy")}
                copiedLabel={t("automations.webhook.secret.copied")}
                failedLabel={t("automations.webhook.secret.copyFailed")}
              />
            </div>
          )}
        </Show>
        <Disclosure
          title={t("automations.webhook.auth.advanced")}
          class="automations-page__webhook-auth"
        >
          <div class="automations-page__webhook-auth-body">
            <p class="automations-page__webhook-state">
              {t("automations.webhook.auth.current", { mode: authModeLabel(authMode()) })}
            </p>
            <p class="automations-page__webhook-hint">{t("automations.webhook.auth.hint")}</p>
            <InlineConfirm
              armed={authSwitchArmed()}
              label={t("automations.webhook.auth.switch", { mode: authModeLabel(otherMode()) })}
              confirmLabel={t("automations.webhook.auth.switchConfirm")}
              hint={t("automations.webhook.auth.switchHint")}
              disabled={busy()}
              working={authBusy()}
              onArm={() => setAuthSwitchArmed(true)}
              onCancel={() => setAuthSwitchArmed(false)}
              onConfirm={switchAuthMode}
            />
          </div>
        </Disclosure>
      </section>

      <section class="automations-page__webhook-section">
        <h4>{t("automations.webhook.test.title")}</h4>
        <Field
          label={t("automations.webhook.test.label")}
          hint={t("automations.webhook.test.hint")}
        >
          <Textarea
            value={testPayload()}
            rows={3}
            placeholder={t("automations.webhook.test.placeholder")}
            spellcheck={false}
            disabled={testing()}
            onInput={(event) => {
              setTestPayload(event.currentTarget.value);
              setTestResult(null);
            }}
          />
        </Field>
        <div class="automations-page__webhook-test-row">
          <Button
            variant="quiet"
            loading={testing()}
            disabled={busy() || testPayload().trim() === ""}
            onClick={() => void sendTest()}
          >
            {testing() ? t("automations.webhook.test.sending") : t("automations.webhook.test.send")}
          </Button>
          <Show when={testResult()}>
            {(result) => (
              <div class="automations-page__webhook-test-result">
                <p role="status">{testResultText(result())}</p>
                <Show when={props.bot}>
                  {(bot) => (
                    <Button variant="link" onClick={() => props.onOpenBot?.(bot())}>
                      {t("automations.openBot")}
                    </Button>
                  )}
                </Show>
              </div>
            )}
          </Show>
        </div>
      </section>

      <p class="automations-page__webhook-note">{t("automations.webhook.note")}</p>
    </section>
  );
}
