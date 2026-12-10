import { dynamic } from "@solidjs/web";
import { createEffect, createSignal, Show } from "solid-js";
import { ApiError, api } from "@/shared/api";
import { formatDeviceCode, normalizeDeviceCode } from "@/shared/authentication";
import { type MessageKey, t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import Brand from "@/shared/ui/Brand";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import "./terminal.css";

export interface TerminalApprovalAccount {
  display_name: string;
  role?: string;
}

export interface TerminalApprovalPageProps {
  account: TerminalApprovalAccount;
  code: string | null;
  /** Draw the entry head and full-page ground when this page is the whole route. */
  standalone?: boolean;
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

function refusesCode(reason: unknown): boolean {
  return (
    reason instanceof ApiError &&
    (reason.status === 400 || reason.status === 404 || reason.code === "invalid_argument")
  );
}

function roleName(role: string): string {
  return t(`settings.people.role.${role}` as MessageKey);
}

export default function TerminalApprovalPage(props: TerminalApprovalPageProps) {
  // The standalone route is its own page, so it keeps the banner landmark; the
  // Host root already renders the page's `<main>` around this body.
  const Root = dynamic(() => (props.standalone ? "main" : "div"), { static: true });
  const [state, setState] = createSignal<ApprovalState>(
    normalizeDeviceCode(props.code ?? "") === "" ? "entry" : "ready",
  );
  const [code, setCode] = createSignal(normalizeDeviceCode(props.code ?? ""));
  const [codeDraft, setCodeDraft] = createSignal(normalizeDeviceCode(props.code ?? ""));
  const [previewClient, setPreviewClient] = createSignal<string | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  let heading: HTMLHeadingElement | undefined;
  let codeInput: HTMLInputElement | undefined;

  createEffect(code, (requested) => {
    setPreviewClient(null);
    if (requested === "") return;
    let active = true;
    void api.devicePreview(formatDeviceCode(requested)).then(
      (preview) => {
        if (active && preview.client !== "") setPreviewClient(preview.client);
      },
      () => {
        // The preview adds context; it is not permission to approve.
      },
    );
    return () => {
      active = false;
    };
  });

  createEffect(
    () => state() === "ready",
    (ready) => {
      if (ready) queueMicrotask(() => heading?.focus());
    },
  );

  const approvalHeading = () => {
    const identity = {
      name: props.account.display_name,
      role: props.account.role ? roleName(props.account.role) : "",
    };
    if (previewClient() === null) {
      return props.account.role
        ? t("device.approval.title", identity)
        : t("device.approval.titleNoRole", { name: identity.name });
    }
    const client = previewClient();
    if (client === null) return t("device.approval.titleNoRole", { name: identity.name });
    return props.account.role
      ? t("device.approval.titleNamed", { ...identity, client })
      : t("device.approval.titleNamedNoRole", { name: identity.name, client });
  };

  const headingText = () => {
    if (state() === "entry") return t("device.entry.title");
    if (state() === "approved") return t("device.approved.title");
    if (state() === "declined") return t("device.declined.title");
    if (state() === "invalid") return t("device.invalid.title");
    return approvalHeading();
  };

  const busy = () => state() === "approving" || state() === "declining";

  function enterCode(value: string): void {
    const next = normalizeDeviceCode(value);
    if (next === "") return;
    setCode(next);
    setError(null);
    setState("ready");
    history.replaceState({}, "", `/device?code=${encodeURIComponent(formatDeviceCode(next))}`);
  }

  function retry(): void {
    setCode("");
    setCodeDraft("");
    setError(null);
    setState("entry");
    queueMicrotask(() => codeInput?.focus());
  }

  async function allow(): Promise<void> {
    if (state() !== "ready" || code() === "") return;
    setError(null);
    setState("approving");
    try {
      await api.deviceApprove(formatDeviceCode(code()));
    } catch (reason) {
      if (refusesCode(reason)) {
        history.replaceState({}, "", "/device");
        setState("invalid");
      } else {
        setError(messageFor(reason));
        setState("ready");
      }
      return;
    }
    history.replaceState({}, "", "/device");
    setState("approved");
  }

  async function decline(): Promise<void> {
    if (state() !== "ready" || code() === "") return;
    setError(null);
    setState("declining");
    try {
      await api.deviceDeny(formatDeviceCode(code()));
    } catch (reason) {
      if (refusesCode(reason)) {
        props.onLeave();
      } else {
        setError(messageFor(reason));
        setState("ready");
      }
      return;
    }
    history.replaceState({}, "", "/device");
    setState("declined");
  }

  return (
    <Root
      class={`terminal-approval${props.standalone ? " terminal-approval--standalone" : ""}`}
      aria-busy={busy() ? "true" : "false"}
    >
      <Show when={props.standalone}>
        <header class="terminal-approval__head">
          <Brand href="/" />
          <LocaleSwitch />
        </header>
      </Show>
      <p class="terminal-approval__status" role="status" aria-live="polite">
        {state() === "approving"
          ? t("device.approval.allowing")
          : state() === "declining"
            ? t("device.approval.declining")
            : headingText()}
      </p>
      <div class="terminal-approval__body">
        <div class="terminal-approval__column">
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
                  maxlength={9}
                  required
                  placeholder={t("device.entry.placeholder")}
                  value={codeDraft()}
                  onInput={(event) => setCodeDraft(normalizeDeviceCode(event.currentTarget.value))}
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
            <h1 ref={heading} class="terminal-approval__title" tabindex="-1">
              {headingText()}
            </h1>
            <p class="terminal-approval__sub">{t("device.approval.sub")}</p>
            <div class="terminal-approval__code">{formatDeviceCode(code())}</div>
            <p class="terminal-approval__note">{t("device.approval.note")}</p>
            <Show when={error()}>
              {(message) => (
                <p class="terminal-approval__error" role="alert">
                  {message()}
                </p>
              )}
            </Show>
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
                disabled={busy()}
                onClick={() => void allow()}
              >
                {state() === "approving"
                  ? t("device.approval.allowing")
                  : t("device.approval.allow")}
              </button>
            </div>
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
        </div>
      </div>
    </Root>
  );
}
