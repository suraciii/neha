import {
  createEffect,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  Show,
  untrack,
} from "solid-js";
import { appDownloadStateFrom } from "@/shared/client-apps";
import { api } from "@/shared/http";
import { type MessageKey, t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import CommandSnippet from "@/shared/ui/CommandSnippet";
import CopyButton from "@/shared/ui/CopyButton";
import Icon, { type IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import ComputerArrival from "./ComputerArrival";
import { releasesPageHref, remoteSpaceOrigin } from "./presentation";
import type { ComputersViewContext } from "./types";
import "./ComputerPairView.css";

type PairMethod = "code" | "token" | "direct";
const methods: { method: PairMethod; label: MessageKey; icon: IconName }[] = [
  { method: "code", label: "settings.computers.pair.code.use", icon: "terminal" },
  { method: "token", label: "settings.computers.pair.token.use", icon: "key" },
  { method: "direct", label: "settings.computers.pair.direct.use", icon: "link" },
];

// Accept a pasted XXXX-XXXX, with or without the separator. Never silently
// truncate a longer value into a different, valid code.
const compact = (raw: string) =>
  raw
    .normalize("NFKC")
    .toUpperCase()
    .replace(/[\s‐‑–—−-]/g, "");

function PairingCode(props: { ctx: ComputersViewContext }) {
  const { state, props: section } = props.ctx;
  const [refused, setRefused] = createSignal(false);
  const [overlong, setOverlong] = createSignal(false);
  const [selection, setSelection] = createSignal<[number, number]>([0, 0]);
  const code = () => compact(state.pairingCode());
  const invalid = () => overlong() || /[^A-HJ-NP-Z2-9]/.test(code());
  const error = () =>
    invalid()
      ? t("settings.computers.pair.code.invalid")
      : refused()
        ? t("settings.computers.pair.code.error")
        : null;
  const codeHeadingId = createUniqueId(),
    codeExpiryId = createUniqueId(),
    codeErrorId = createUniqueId();
  let input: HTMLInputElement | undefined;
  let live = true;
  onCleanup(() => {
    live = false;
  });
  function select(field: HTMLInputElement) {
    const count = (n: number | null) =>
      compact(field.value.slice(0, n ?? field.value.length)).length;
    setSelection([count(field.selectionStart), count(field.selectionEnd)]);
  }
  function position(event: MouseEvent & { currentTarget: HTMLInputElement }) {
    const field = event.currentTarget;
    if (event.detail !== 1 || field.selectionStart !== field.selectionEnd) return;
    const cells = field.parentElement?.querySelectorAll(".computer-pair__otp-cell");
    if (!cells) return;
    const at = Array.from(cells).findIndex((n) => event.clientX <= n.getBoundingClientRect().right);
    let start = 0;
    if (at < 0) {
      start = field.value.length;
    } else {
      while (start < field.value.length && compact(field.value.slice(0, start + 1)).length <= at)
        start++;
    }
    field.setSelectionRange(start, start + (code().length === 8 ? 1 : 0));
    select(field);
  }
  async function submit() {
    if (section.busy || invalid() || code().length !== 8) return;
    const submitted = state.pairingCode();
    const token = code();
    setRefused(false);
    section.onNote(null);
    const id = await section.onAdd(`${token.slice(0, 4)}-${token.slice(4)}`);
    if (id !== null && state.pairingCode() === submitted) state.setPairingCode("");
    if (!live) return;
    if (id === null) {
      setRefused(true);
      input?.focus();
      input?.select();
      return;
    }
    section.onNote("settings.computers.add.done");
    if (!props.ctx.revealComputer(id)) props.ctx.setPendingDetail(id);
  }
  return (
    <form
      class="computer-pair__issue"
      aria-labelledby={codeHeadingId}
      onSubmit={(e) => {
        e.preventDefault();
        void submit();
      }}
    >
      <div class="computer-pair__head">
        <h3 class="computer-pair__title" id={codeHeadingId}>
          {t("settings.computers.pair.code.terminal")}
        </h3>
        <span class="computer-pair__timer" id={codeExpiryId}>
          <Icon name="clock" size="sm" />
          {t("settings.computers.pair.code.expiry")}
        </span>
      </div>
      <div class={["computer-pair__otp", { "computer-pair__otp--invalid": !!error() }]}>
        <For each={[0, 1, 2, 3, 4, 5, 6, 7]}>
          {(i) => (
            <>
              <Show when={i === 4}>
                <span class="computer-pair__otp-separator" aria-hidden="true">
                  –
                </span>
              </Show>
              <span
                aria-hidden="true"
                class={[
                  "computer-pair__otp-cell",
                  {
                    "computer-pair__otp-cell--current":
                      selection()[0] === selection()[1] && Math.min(selection()[0], 7) === i,
                    "computer-pair__otp-cell--chosen": i >= selection()[0] && i < selection()[1],
                  },
                ]}
              >
                {code().charAt(i)}
              </span>
            </>
          )}
        </For>
        <input
          ref={input}
          class="computer-pair__otp-input"
          type="text"
          id="computer-pairing-code"
          name="pairing_code"
          value={state.pairingCode()}
          disabled={section.busy}
          autocomplete="off"
          autocapitalize="characters"
          spellcheck={false}
          inputmode="text"
          aria-labelledby={codeHeadingId}
          aria-describedby={error() ? `${codeExpiryId} ${codeErrorId}` : codeExpiryId}
          aria-invalid={error() ? "true" : undefined}
          onInput={(e) => {
            // A pasted token or direct code must never become a saved draft.
            const field = e.currentTarget;
            const tooLong = field.value.length > 32 || compact(field.value).length > 8;
            setOverlong(tooLong);
            if (tooLong) field.value = "";
            setRefused(false);
            state.setPairingCode(field.value);
            select(field);
          }}
          onClick={position}
          onKeyUp={(e) => select(e.currentTarget)}
          onSelect={(e) => select(e.currentTarget)}
          onFocus={(e) => select(e.currentTarget)}
        />
      </div>
      <Show when={error()}>
        {(message) => (
          <p class="field__error" role="alert" id={codeErrorId}>
            {message()}
          </p>
        )}
      </Show>
      <Button
        type="submit"
        variant="primary"
        size="lg"
        wide
        disabled={section.busy || code().length !== 8 || invalid()}
      >
        {section.busy ? t("common.working") : t("settings.computers.add.action")}
      </Button>
    </form>
  );
}

function formatRemaining(milliseconds: number): string {
  const total = Math.ceil(Math.max(0, milliseconds) / 1_000);
  const minutes = Math.floor(total / 60);
  const seconds = total % 60;
  return `${minutes}:${String(seconds).padStart(2, "0")}`;
}

// A keyed method owns one short-lived secret. Changing method, leaving Add or
// switching Settings sections destroys the entire view, including late replies.
function PairSecret(props: { ctx: ComputersViewContext; method: "token" | "direct" }) {
  const section = props.ctx.props;
  const direct = props.method === "direct";
  const msg = (
    key:
      | "label"
      | "generate"
      | "regenerate"
      | "copy"
      | "copied"
      | "copyFailed"
      | "show"
      | "hide"
      | "error",
  ) => t(`settings.computers.pair.${props.method}.${key}`);
  const [issued, setIssued] = createSignal<{ value: string; deadline: number } | null>(null);
  const [revealed, setRevealed] = createSignal(false);
  const [pending, setPending] = createSignal(false);
  const [error, setError] = createSignal<MessageKey | null>(null);
  const [now, setNow] = createSignal(Date.now());
  let active = true;
  onCleanup(() => {
    active = false;
  });
  createEffect(issued, (current) => {
    if (!current) return;
    const update = () => {
      setNow(Date.now());
      if (Date.now() >= current.deadline) {
        setIssued(null);
        setError("settings.computers.pair.secret.expired");
      }
    };
    const timer = setInterval(update, 1000);
    document.addEventListener("visibilitychange", update);
    return () => {
      clearInterval(timer);
      document.removeEventListener("visibilitychange", update);
    };
  });
  async function generate() {
    if (section.busy || pending()) return;
    section.onNote(null);
    setPending(true);
    setError(null);
    setRevealed(false);
    setIssued(null);
    const started = Date.now();
    try {
      const reply = direct ? await api.directPair(true) : await section.onCreatePairToken();
      if (!active) return;
      const value = reply && ("token" in reply ? reply.token : reply.code);
      if (!value || !reply) {
        setError(`settings.computers.pair.${props.method}.error`);
        return;
      }
      const deadline = started + reply.expires_in * 1000;
      if (!(deadline > Date.now())) {
        setError("settings.computers.pair.secret.expired");
        return;
      }
      setNow(Date.now());
      setIssued({ value, deadline });
    } catch {
      if (active) setError(`settings.computers.pair.${props.method}.error`);
    } finally {
      if (active) setPending(false);
    }
  }
  return (
    <section class="computer-pair__issue">
      <ComputerArrival ctx={props.ctx} />
      <div class="computer-pair__head">
        <h3 class="computer-pair__title">{msg("label")}</h3>
        <Show when={issued()}>
          {(current) => (
            <span class="computer-pair__timer">
              <Icon name="clock" size="sm" />
              {t("settings.computers.pair.secret.expires", {
                time: formatRemaining(current().deadline - now()),
              })}
            </span>
          )}
        </Show>
      </div>
      <Show when={error()}>
        {(key) => (
          <p class="field__error" role="alert">
            {t(key())}
          </p>
        )}
      </Show>
      <Show
        when={issued()}
        fallback={
          <Button
            wide
            size="lg"
            variant="primary"
            disabled={section.busy}
            loading={pending()}
            onClick={() => void generate()}
          >
            {msg("generate")}
          </Button>
        }
      >
        {(current) => (
          <>
            <div class="computer-pair__secret">
              <code class="mono computer-pair__secret-value">
                {revealed() ? current().value : "•••• •••• ••••"}
              </code>
              <div class="computer-pair__secret-actions">
                <IconButton
                  variant="ghost"
                  icon={revealed() ? "eye-off" : "eye"}
                  label={msg(revealed() ? "hide" : "show")}
                  onClick={() => setRevealed(!revealed())}
                />
                <CopyButton
                  value={current().value}
                  label={msg("copy")}
                  copiedLabel={msg("copied")}
                  failedLabel={msg("copyFailed")}
                  onResult={(r) => {
                    if (r === "failed") setRevealed(true);
                  }}
                />
              </div>
            </div>
            <div class="computer-pair__issue-actions">
              <span class="computer-pair__hint">{t("settings.computers.pair.secret.paste")}</span>
              <Button
                variant="link"
                size="sm"
                disabled={section.busy}
                onClick={() => void generate()}
              >
                {msg("regenerate")}
              </Button>
            </div>
          </>
        )}
      </Show>
    </section>
  );
}

export default function ComputerPairView(props: { ctx: ComputersViewContext }) {
  const ctx = props.ctx;
  const [installService, setInstallService] = createSignal(false);
  const [help, setHelp] = createSignal(false);
  const [picked, setPicked] = createSignal<PairMethod | null>(
    untrack(ctx.state.pairingCode) ? "code" : null,
  );
  const origin = () => remoteSpaceOrigin(ctx.props.externalOrigin);
  // The command line comes from the releases page the Deployment names; an
  // Operator who turned downloads off leaves no link to bypass it with.
  const cliHref = () => releasesPageHref(appDownloadStateFrom(ctx.props.deployment));
  // A token needs a usable --space argument. A direct code carries its own
  // destination; entering an existing short code needs neither address.
  const available = (kind: PairMethod) =>
    kind === "code" || (kind === "direct" ? ctx.props.isLocalDeployment : !!origin());
  const method = (): PairMethod => {
    const requested = picked();
    if (requested && available(requested)) return requested;
    return ctx.props.isLocalDeployment && !origin() ? "direct" : "code";
  };
  const runHeadingId = createUniqueId();
  const command = () =>
    [
      "neha computer pair",
      method() !== "code" && "--connect",
      method() !== "direct" && origin() && `--space ${origin()}`,
      installService() && "--install-service",
    ]
      .filter(Boolean)
      .join(" ");
  const alternatives = () => methods.filter((o) => o.method !== method() && available(o.method));
  let root: HTMLDivElement | undefined;
  function chooseMethod(next: PairMethod) {
    setPicked(next);
    queueMicrotask(() =>
      root
        ?.querySelector<HTMLElement>(".computer-pair__issue input, .computer-pair__issue button")
        ?.focus(),
    );
  }
  return (
    <div class="computer-pair" ref={root}>
      <Show
        when={method() === "direct" || origin()}
        fallback={<p class="computer-pair__hint">{t("settings.computers.pair.localOnly")}</p>}
      >
        <section class="computer-pair__run" aria-labelledby={runHeadingId}>
          <div class="computer-pair__head">
            <h3 class="computer-pair__title" id={runHeadingId}>
              {t("settings.computers.pair.command.title")}
            </h3>
            <Show when={cliHref()}>
              {(href) => (
                <Button
                  variant="link"
                  size="sm"
                  class="computer-pair__cli"
                  href={href()}
                  target="_blank"
                  rel="noopener noreferrer"
                  iconEnd="arrow-up-right"
                >
                  {t("settings.computers.pair.installCli")}
                </Button>
              )}
            </Show>
          </div>
          <div class="computer-pair__service">
            <Checkbox
              checked={installService()}
              onChange={setInstallService}
              disabled={ctx.props.busy}
            >
              {t("settings.computers.pair.service")}
            </Checkbox>
            <IconButton
              icon="info"
              label={t("settings.computers.pair.service.about")}
              size="sm"
              variant="ghost"
              ariaExpanded={help()}
              onClick={() => setHelp(!help())}
            />
          </div>
          <Show when={help()}>
            <p class="computer-pair__hint">{t("settings.computers.pair.service.help")}</p>
          </Show>
          <CommandSnippet command={command()} />
        </section>
      </Show>
      <Show when={method()} keyed>
        {(current) =>
          current === "code" ? <PairingCode ctx={ctx} /> : <PairSecret ctx={ctx} method={current} />
        }
      </Show>
      <Show when={alternatives().length > 0}>
        <div class="computer-pair__alternatives">
          <For each={alternatives()}>
            {(option) => (
              <button
                type="button"
                class="computer-pair__alternative"
                disabled={ctx.props.busy}
                onClick={() => chooseMethod(option.method)}
              >
                <Icon name={option.icon} size="sm" />
                <span>{t(option.label)}</span>
                <Icon name="chevron-right" size="sm" class="computer-pair__alternative-chevron" />
              </button>
            )}
          </For>
        </div>
      </Show>
    </div>
  );
}
