import { dynamic } from "@solidjs/web";
import { createEffect, createSignal, Show } from "solid-js";
import type { DevicePreview } from "@/shared/api";
import { formatDeviceCode, normalizeDeviceCode } from "@/shared/authentication";
import { ApiError, api } from "@/shared/http";
import { type MessageKey, t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { browserLocation } from "@/shared/lib/navigation";
import Banner from "@/shared/ui/Banner";
import Brand from "@/shared/ui/Brand";
import Button from "@/shared/ui/Button";
import Disclosure from "@/shared/ui/Disclosure";
import { Field, Input } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import PageHeader from "@/shared/ui/PageHeader";
import VerificationCode from "@/shared/ui/VerificationCode";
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
  "entry" | "ready" | "approving" | "approved" | "declining" | "declined" | "invalid";

/** What the pending request revealed before anyone decided about it. */
type PreviewState = "idle" | "checking" | "ready" | "failed";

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
  const initialCode = normalizeDeviceCode(props.code ?? "");
  const [state, setState] = createSignal<ApprovalState>(initialCode === "" ? "entry" : "ready");
  const [code, setCode] = createSignal(initialCode);
  const [codeDraft, setCodeDraft] = createSignal(initialCode);
  const [preview, setPreview] = createSignal<DevicePreview | null>(null);
  const [previewState, setPreviewState] = createSignal<PreviewState>(
    initialCode === "" ? "idle" : "checking",
  );
  const [previewAttempt, setPreviewAttempt] = createSignal(0);
  const [error, setError] = createSignal<string | null>(null);
  let heading: HTMLHeadingElement | undefined;
  let codeInput: HTMLInputElement | undefined;

  createEffect(
    () => [code(), previewAttempt()] as const,
    ([requested]) => {
      setPreview(null);
      if (requested === "") {
        setPreviewState("idle");
        return;
      }
      setPreviewState("checking");
      let active = true;
      void api.devicePreview(formatDeviceCode(requested)).then(
        (answer) => {
          if (!active) return;
          setPreview(answer);
          setPreviewState("ready");
        },
        () => {
          // A preview adds context; an answer nobody could read withholds
          // approval until it succeeds, because allowing blind would decide
          // about a request the page could not even name.
          if (active) setPreviewState("failed");
        },
      );
      return () => {
        active = false;
      };
    },
  );

  const isDesktop = () => preview()?.client_kind === "desktop";
  const isAndroid = () => preview()?.client_kind === "android";
  const invitedSpace = () => preview()?.space ?? null;
  const previewPending = () => previewState() === "checking";
  const previewFailed = () => previewState() === "failed";
  // The request still names an invitation that no longer reveals its Space:
  // it is spent, revoked, or expired, so approval could only fail at the
  // server. The page explains that instead of offering the join.
  const invitationUnavailable = () =>
    previewState() === "ready" && preview()?.invitation === true && invitedSpace() === null;
  const canApprove = () =>
    state() === "ready" && previewState() === "ready" && !invitationUnavailable();
  const previewClient = () => {
    const answer = preview();
    if (answer === null) return null;
    // The native shells reuse a browser or Custom Tab, so their user agent says
    // "Mac Chrome" or "Android Chrome". Name the app the reader actually opened.
    if (answer.client_kind === "desktop") return t("device.approval.desktopClient");
    if (answer.client_kind === "android") return t("device.approval.androidClient");
    return answer.client === "" ? null : answer.client;
  };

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
    const client = previewClient();
    if (client === null) {
      return props.account.role
        ? t("device.approval.title", identity)
        : t("device.approval.titleNoRole", { name: identity.name });
    }
    if (isDesktop()) {
      return props.account.role
        ? t("device.approval.titleDesktop", identity)
        : t("device.approval.titleDesktopNoRole", { name: identity.name });
    }
    if (isAndroid()) {
      return props.account.role
        ? t("device.approval.titleAndroid", identity)
        : t("device.approval.titleAndroidNoRole", { name: identity.name });
    }
    return props.account.role
      ? t("device.approval.titleNamed", { ...identity, client })
      : t("device.approval.titleNamedNoRole", { name: identity.name, client });
  };

  const approveLabel = () => {
    if (invitedSpace() === null) return t("device.approval.allow");
    if (isDesktop()) return t("device.approval.joinDesktop");
    if (isAndroid()) return t("device.approval.joinAndroid");
    return t("device.approval.joinOther");
  };

  const approvedTitle = () => {
    if (isDesktop()) return t("device.approved.titleDesktop");
    if (isAndroid()) return t("device.approved.titleAndroid");
    return t("device.approved.title");
  };

  const approvedSub = () => {
    if (isDesktop()) return t("device.approved.subDesktop");
    if (isAndroid()) return t("device.approved.subAndroid");
    return t("device.approved.sub");
  };

  const approvalSub = () => {
    if (isDesktop()) return t("device.approval.subDesktop");
    if (isAndroid()) return t("device.approval.subAndroid");
    return t("device.approval.sub");
  };

  const approvalNote = () => {
    if (isDesktop()) return t("device.approval.noteDesktop");
    if (isAndroid()) return t("device.approval.noteAndroid");
    return t("device.approval.note");
  };

  const headingText = () => {
    if (state() === "entry") return t("device.entry.title");
    if (state() === "approved") return approvedTitle();
    if (state() === "declined") return t("device.declined.title");
    if (state() === "invalid") return t("device.invalid.title");
    if (previewPending()) return t("device.approval.titlePending");
    return approvalHeading();
  };

  const busy = () => state() === "approving" || state() === "declining";

  // The Console seeds `{surface, step, entry}` on its document; changing the
  // device address replaces the path but must keep that state so the shell
  // still steps inside the Console.
  function replaceDeviceAddress(path: string): void {
    history.replaceState(history.state, "", path);
  }

  function enterCode(value: string): void {
    const next = normalizeDeviceCode(value);
    if (next === "") return;
    setCode(next);
    setError(null);
    setState("ready");
    replaceDeviceAddress(`/device?code=${encodeURIComponent(formatDeviceCode(next))}`);
  }

  function retry(): void {
    setCode("");
    setCodeDraft("");
    setError(null);
    setState("entry");
    queueMicrotask(() => codeInput?.focus());
  }

  function retryPreview(): void {
    setError(null);
    setPreviewAttempt((attempt) => attempt + 1);
  }

  async function allow(): Promise<void> {
    if (state() !== "ready" || code() === "") return;
    setError(null);
    setState("approving");
    try {
      await api.deviceApprove(formatDeviceCode(code()));
    } catch (reason) {
      if (refusesCode(reason)) {
        replaceDeviceAddress("/device");
        setState("invalid");
      } else {
        setError(messageFor(reason));
        setState("ready");
      }
      return;
    }
    replaceDeviceAddress("/device");
    setState("approved");
    if (isAndroid()) {
      // Zero-secret signal back to MainActivity from this foreground user
      // gesture; the native poller delivers the Host Session cookie separately.
      browserLocation.assign("neha://auth-done");
    }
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
    replaceDeviceAddress("/device");
    setState("declined");
  }

  return (
    <Root
      class={`terminal-approval${props.standalone ? " terminal-approval--standalone" : ""}`}
      aria-busy={busy() || previewPending() ? "true" : "false"}
    >
      <Show when={props.standalone}>
        <PageHeader
          class="terminal-approval__head"
          measure="full"
          start={<Brand href="/" />}
          actions={<LocaleSwitch />}
        />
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
              <Field label={t("device.entry.label")} class="terminal-approval__field">
                <Input
                  ref={(element) => {
                    codeInput = element;
                  }}
                  class="terminal-approval__input"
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
              </Field>
              <Button variant="primary" wide type="submit" disabled={codeDraft() === ""}>
                {t("device.entry.action")}
              </Button>
              <p class="terminal-approval__caution">{t("device.entry.caution")}</p>
              <Disclosure class="terminal-approval__details" title={t("device.entry.haveNone")}>
                <code class="terminal-approval__command">
                  {`neha login --server ${location.origin} --device-code`}
                </code>
              </Disclosure>
            </form>
          </Show>

          <Show when={state() === "ready" || busy()}>
            <h1 ref={heading} class="terminal-approval__title" tabindex="-1">
              {headingText()}
            </h1>
            <Show when={invitedSpace()}>
              {(space) => (
                <p class="terminal-approval__sub">
                  {t("device.approval.joinSpace", { space: space().space_name })}
                  <br />
                  <span class="terminal-approval__note">
                    {t("device.approval.invitedBy", { inviter: space().inviter })}
                  </span>
                </p>
              )}
            </Show>
            <Show when={!previewPending()}>
              <p class="terminal-approval__sub">{approvalSub()}</p>
            </Show>
            <VerificationCode
              class="terminal-approval__code"
              size="lg"
              code={formatDeviceCode(code())}
              copyLabel={t("device.code.copy")}
              copiedLabel={t("device.code.copied")}
              failedLabel={t("device.code.copyFailed")}
            />
            <Show when={previewPending()}>
              <p class="terminal-approval__note">{t("device.approval.checking")}</p>
            </Show>
            <Show when={previewFailed()}>
              <Banner tone="error" class="terminal-approval__error">
                {t("device.approval.previewFailed")}
              </Banner>
              <Button variant="quiet" class="terminal-approval__retry" onClick={retryPreview}>
                {t("common.retry")}
              </Button>
            </Show>
            <Show when={invitationUnavailable()}>
              <Banner tone="error" class="terminal-approval__error">
                {t("device.approval.invitationUnavailable")}
              </Banner>
            </Show>
            <Show when={!previewPending() && !previewFailed()}>
              <p class="terminal-approval__note">{approvalNote()}</p>
            </Show>
            <Show when={error()}>
              {(message) => (
                <Banner tone="error" class="terminal-approval__error">
                  {message()}
                </Banner>
              )}
            </Show>
            <div class="terminal-approval__actions">
              <Button variant="quiet" disabled={busy()} onClick={() => void decline()}>
                {state() === "declining"
                  ? t("device.approval.declining")
                  : t("device.approval.decline")}
              </Button>
              <Show
                when={invitationUnavailable()}
                fallback={
                  <Button
                    variant="primary"
                    disabled={busy() || !canApprove()}
                    onClick={() => void allow()}
                  >
                    {state() === "approving" ? t("device.approval.allowing") : approveLabel()}
                  </Button>
                }
              >
                <Button variant="primary" onClick={props.onLeave}>
                  {t("device.approval.back")}
                </Button>
              </Show>
            </div>
          </Show>

          <Show when={state() === "approved"}>
            <div class="terminal-approval__check" aria-hidden="true">
              <Icon name="check" size="md" />
            </div>
            <h1 class="terminal-approval__title">{approvedTitle()}</h1>
            <p class="terminal-approval__sub">{approvedSub()}</p>
            <Show when={isAndroid()}>
              <Button variant="primary" href="neha://auth-done">
                {t("device.approved.returnAndroid")}
              </Button>
            </Show>
            <Button variant="link" class="terminal-approval__link" onClick={props.onOpenSessions}>
              {t("device.approved.sessions")}
            </Button>
          </Show>

          <Show when={state() === "declined"}>
            <h1 class="terminal-approval__title">{t("device.declined.title")}</h1>
            <p class="terminal-approval__sub">{t("device.declined.sub")}</p>
            <Button variant="quiet" onClick={props.onLeave}>
              {t("device.declined.back")}
            </Button>
          </Show>

          <Show when={state() === "invalid"}>
            <h1 class="terminal-approval__title">{t("device.invalid.title")}</h1>
            <p class="terminal-approval__sub">{t("device.invalid.sub")}</p>
            <Button variant="primary" wide onClick={retry}>
              {t("device.invalid.action")}
            </Button>
          </Show>
        </div>
      </div>
    </Root>
  );
}
