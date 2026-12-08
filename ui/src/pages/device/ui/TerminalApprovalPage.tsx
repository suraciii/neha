import { createEffect, createSignal, Show } from "solid-js";
import { type Account, ApiError, type Commands, ProtocolError } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { uuidv7 } from "@/shared/lib/uuid";
import Brand from "@/shared/ui/Brand";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import "./TerminalApprovalPage.css";

export interface TerminalApprovalPageProps {
  commands: Commands;
  account: Account;
  code: string | null;
  onLeave: () => void;
  onOpenSessions: () => void;
}

type ApprovalState =
  | "entry"
  | "ready"
  | "approving"
  | "approved"
  | "declining"
  | "declined"
  | "invalid";

function normalizeCode(value: string): string {
  return value.replace(/\s+/g, "").toUpperCase().slice(0, 16);
}

function refusesCode(reason: unknown): boolean {
  if (reason instanceof ApiError) {
    return reason.status === 400 || reason.status === 404 || reason.code === "invalid_argument";
  }
  return reason instanceof ProtocolError && reason.certain && reason.code === "invalid_argument";
}

function nothingToDecline(reason: unknown): boolean {
  if (reason instanceof ApiError) return reason.code === "invalid_argument";
  return reason instanceof ProtocolError && reason.certain && reason.code === "invalid_argument";
}

function roleName(account: Account): string {
  return t(`settings.people.role.${account.role}` as MessageKey);
}

export default function TerminalApprovalPage(props: TerminalApprovalPageProps) {
  const [state, setState] = createSignal<ApprovalState>(
    normalizeCode(props.code ?? "") === "" ? "entry" : "ready",
  );
  const [code, setCode] = createSignal(normalizeCode(props.code ?? ""));
  // Typing an entry is not a request to preview it; only a submitted code asks
  // the Space which terminal is waiting.
  const [codeDraft, setCodeDraft] = createSignal(normalizeCode(props.code ?? ""));
  const [hosted, setHosted] = createSignal<boolean | null>(null);
  // The terminal's own name is optional context: a failed preview leaves the
  // generic heading and never stands between the User and Allow.
  const [previewClient, setPreviewClient] = createSignal<string | null>(null);
  // Whether this Space's deployment state is still unknown. A read that failed
  // must not become a promise that approval will work: a delegated Space would
  // refuse every attempt, so the page offers another read instead.
  const [deploymentUnknown, setDeploymentUnknown] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  // One command id per action, code, and Account, kept across a retry. The Space
  // records the answer against it, so a retry after a lost answer reports the
  // result of the attempt that was already committed rather than refusing a
  // consumed code.
  let approvalCommand: string | null = null;
  let declineCommand: string | null = null;
  let readyTitle: HTMLHeadingElement | undefined;
  let codeInput: HTMLInputElement | undefined;

  function readDeployment(commands: Commands): void {
    setDeploymentUnknown(false);
    void commands.command<{ hosted?: boolean }>("space_settings").then(
      (settings) => {
        setHosted(settings.hosted === true);
      },
      () => {
        setHosted(null);
        setDeploymentUnknown(true);
      },
    );
  }

  createEffect(
    () => props.account,
    () => readDeployment(props.commands),
  );

  createEffect(code, (requested) => {
    setPreviewClient(null);
    if (requested === "") return;
    let active = true;
    void props.commands
      .command<{ client: string; expires_in: number }>("device_preview", { code: requested })
      .then(
        (preview) => {
          if (active && preview.client !== "") setPreviewClient(preview.client);
        },
        () => {
          // The preview is a read, not a precondition for approval.
        },
      );
    return () => {
      active = false;
    };
  });

  createEffect(
    () => [state(), hosted()] as const,
    ([current, deployment]) => {
      if (deployment !== false) return;
      // The destructive Allow keeps no focus of its own: an entry starts in its
      // field, and a ready page puts focus on its heading, where the next key
      // press cannot approve a sign-in by accident.
      if (current === "entry") queueMicrotask(() => codeInput?.focus());
      if (current === "ready") queueMicrotask(() => readyTitle?.focus());
    },
  );

  const approvalHeading = () => {
    const client = previewClient();
    const identity = {
      name: props.account.display_name,
      role: roleName(props.account),
    };
    return client === null
      ? t("device.approval.title", identity)
      : t("device.approval.titleNamed", { ...identity, client });
  };

  const heading = () => {
    if (state() === "entry") return t("device.entry.title");
    if (state() === "approved") return t("device.approved.title");
    if (state() === "declined") return t("device.declined.title");
    if (state() === "invalid") return t("device.invalid.title");
    return approvalHeading();
  };

  const busy = () => state() === "approving" || state() === "declining";

  const announcement = () => {
    if (hosted() === true) return t("device.unavailable.title");
    if (state() === "approving") return t("device.approval.allowing");
    if (state() === "declining") return t("device.approval.declining");
    return heading();
  };

  function enterCode(value: string): void {
    const next = normalizeCode(value);
    if (next === "") return;
    setCode(next);
    setError(null);
    approvalCommand = null;
    declineCommand = null;
    setState("ready");
    history.replaceState({}, "", `/device?code=${encodeURIComponent(next)}`);
  }

  function retry(): void {
    setCode("");
    setCodeDraft("");
    setError(null);
    approvalCommand = null;
    declineCommand = null;
    setState("entry");
    queueMicrotask(() => codeInput?.focus());
  }

  async function allow(): Promise<void> {
    if (state() !== "ready" || hosted() === null || hosted() || code() === "") return;
    setError(null);
    setState("approving");
    approvalCommand ??= uuidv7();
    try {
      await props.commands.command("device_approve", { code: code() }, undefined, approvalCommand);
    } catch (reason) {
      if (refusesCode(reason)) {
        approvalCommand = null;
        history.replaceState({}, "", "/device");
        setState("invalid");
      } else {
        setError(messageFor(reason));
        setState("ready");
      }
      return;
    }
    approvalCommand = null;
    history.replaceState({}, "", "/device");
    setState("approved");
  }

  async function decline(): Promise<void> {
    if (state() !== "ready" || hosted() === null || hosted() || code() === "") return;
    setError(null);
    setState("declining");
    declineCommand ??= uuidv7();
    try {
      await props.commands.command("device_deny", { code: code() }, undefined, declineCommand);
    } catch (reason) {
      if (nothingToDecline(reason)) {
        declineCommand = null;
        props.onLeave();
      } else {
        setError(messageFor(reason));
        setState("ready");
      }
      return;
    }
    declineCommand = null;
    history.replaceState({}, "", "/device");
    setState("declined");
  }

  return (
    <main class="terminal-approval" aria-busy={busy() ? "true" : "false"}>
      <p class="terminal-approval__status" role="status" aria-live="polite">
        {announcement()}
      </p>
      <header class="terminal-approval__head">
        <Brand href="/" />
        <LocaleSwitch />
      </header>
      <div class="terminal-approval__body">
        <div class="terminal-approval__column">
          <Show when={hosted() === true}>
            <h1 class="terminal-approval__title">{t("device.unavailable.title")}</h1>
            <p class="terminal-approval__sub">
              {t("device.unavailable.sub", { command: "neha login --email" })}
            </p>
            <a class="btn btn--quiet" href="/">
              {t("device.declined.back")}
            </a>
          </Show>

          <Show when={hosted() !== true}>
            <Show when={state() === "entry"}>
              <form
                class="terminal-approval__form"
                onSubmit={(event) => {
                  event.preventDefault();
                  enterCode(codeDraft());
                }}
              >
                <h1 class="terminal-approval__title">{t("device.entry.title")}</h1>
                <label class="field terminal-approval__field">
                  <span class="field__label">{t("device.entry.label")}</span>
                  <input
                    ref={codeInput}
                    class="input terminal-approval__input"
                    name="device_code"
                    autocomplete="one-time-code"
                    autocapitalize="characters"
                    spellcheck={false}
                    maxlength={16}
                    required
                    placeholder={t("device.entry.placeholder")}
                    value={codeDraft()}
                    onInput={(event) => setCodeDraft(normalizeCode(event.currentTarget.value))}
                  />
                </label>
                <button
                  class="btn btn--primary btn--wide"
                  type="submit"
                  disabled={codeDraft() === ""}
                >
                  {t("device.entry.action")}
                </button>
                <p class="terminal-approval__caution">{t("device.entry.caution")}</p>
                <details class="terminal-approval__details">
                  <summary>{t("device.entry.haveNone")}</summary>
                  <code class="terminal-approval__command">
                    {`neha login --server ${location.origin} --device-code`}
                  </code>
                </details>
              </form>
            </Show>

            <Show when={state() === "ready" || busy()}>
              <h1 class="terminal-approval__title" tabindex="-1" ref={readyTitle}>
                {heading()}
              </h1>
              <p class="terminal-approval__sub">{t("device.approval.sub")}</p>
              <div class="terminal-approval__code">{code()}</div>
              <p class="terminal-approval__note">{t("device.approval.note")}</p>
              <Show when={error()}>
                {(message) => (
                  <p class="terminal-approval__error" role="alert">
                    {message()}
                  </p>
                )}
              </Show>
              <Show
                when={!deploymentUnknown()}
                fallback={
                  <div class="terminal-approval__unknown" role="status">
                    <p class="terminal-approval__note">{t("device.unknown.note")}</p>
                    <button
                      class="btn btn--quiet"
                      type="button"
                      onClick={() => readDeployment(props.commands)}
                    >
                      {t("common.retry")}
                    </button>
                  </div>
                }
              >
                <div class="terminal-approval__actions">
                  <button
                    class="btn btn--quiet"
                    type="button"
                    disabled={busy()}
                    onClick={() => void decline()}
                  >
                    {state() === "declining"
                      ? t("device.approval.declining")
                      : t("device.approval.decline")}
                  </button>
                  <button
                    class="btn btn--primary"
                    type="button"
                    disabled={busy() || hosted() === null}
                    onClick={() => void allow()}
                  >
                    {state() === "approving"
                      ? t("device.approval.allowing")
                      : t("device.approval.allow")}
                  </button>
                </div>
              </Show>
            </Show>

            <Show when={state() === "approved"}>
              <div class="terminal-approval__check" aria-hidden="true">
                ✓
              </div>
              <h1 class="terminal-approval__title">{t("device.approved.title")}</h1>
              <p class="terminal-approval__sub">{t("device.approved.sub")}</p>
              <button
                class="link-btn terminal-approval__link"
                type="button"
                onClick={props.onOpenSessions}
              >
                {t("device.approved.sessions")}
              </button>
            </Show>

            <Show when={state() === "declined"}>
              <h1 class="terminal-approval__title">{t("device.declined.title")}</h1>
              <p class="terminal-approval__sub">{t("device.declined.sub")}</p>
              <button class="btn btn--quiet" type="button" onClick={props.onLeave}>
                {t("device.declined.back")}
              </button>
            </Show>

            <Show when={state() === "invalid"}>
              <h1 class="terminal-approval__title">{t("device.invalid.title")}</h1>
              <p class="terminal-approval__sub">{t("device.invalid.sub")}</p>
              <button class="btn btn--primary btn--wide" type="button" onClick={retry}>
                {t("device.invalid.action")}
              </button>
            </Show>
          </Show>
        </div>
      </div>
    </main>
  );
}
