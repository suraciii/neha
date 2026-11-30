import { createSignal, Show } from "solid-js";
import { ApiError, api } from "@/shared/api/client";
import type { Account } from "@/shared/api/wire";
import { t } from "@/shared/i18n";
import BotAvatar from "@/shared/ui/BotAvatar";
import Brand from "@/shared/ui/Brand";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";

type Mode = "join" | "login" | "missing-invite";

interface AuthViewProps {
  mode: Mode;
  secret: string;
  onAuthed: (account: Account) => void;
}

export default function AuthView(props: AuthViewProps) {
  const [displayName, setDisplayName] = createSignal("");
  const [password, setPassword] = createSignal("");
  const [pending, setPending] = createSignal(false);
  const [error, setError] = createSignal<unknown>(null);

  const isJoin = () => props.mode === "join";

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (pending()) return;
    setError(null);
    setPending(true);
    try {
      const account = isJoin()
        ? await api.join(props.secret, displayName().trim(), password())
        : await api.login(displayName().trim(), password());
      history.replaceState(null, "", "/");
      props.onAuthed(account);
    } catch (reason) {
      setError(reason);
    } finally {
      setPending(false);
    }
  }

  return (
    <div class="auth">
      {/* The reference fills the sign-in page's white ground with a few Bot
          pictures around the centred mark. They are decoration: no reader
          hears them, they hold no control, and they show on a phone only.
          Two zero-height bands anchor them: the top band hangs its pictures
          above the mark, and the bottom band drops its pictures below the
          form, so neither can reach the form between them. */}
      <div class="auth__decor auth__decor--top" aria-hidden="true">
        <BotAvatar name="Dune" class="auth__shape auth__shape--1" />
        <BotAvatar name="Lark" class="auth__shape auth__shape--2" />
        <BotAvatar name="Nimbus" class="auth__shape auth__shape--3" />
      </div>
      <section class="auth__intro">
        <Brand />
        <div class="auth__copy">
          <h1>{t("auth.headline")}</h1>
          <p class="auth__lede">{t("auth.lede")}</p>
        </div>
        <ul class="auth__points">
          <li>
            <span class="auth__point-dot" />
            {t("auth.point.space")}
          </li>
          <li>
            <span class="auth__point-dot" />
            {t("auth.point.provider")}
          </li>
          <li>
            <span class="auth__point-dot" />
            {t("auth.point.computer")}
          </li>
        </ul>
      </section>

      <section class="auth__card-wrap">
        <div class="auth__card">
          <div class="auth__locale">
            <LocaleSwitch />
          </div>
          <Show when={props.mode === "missing-invite"}>
            <h2>{t("auth.missing.title")}</h2>
            <p class="muted">
              {t("auth.missing.lead")} <code>neha serve</code> {t("auth.missing.mid")}{" "}
              <code>#</code>
              {t("auth.missing.tail")}
            </p>
          </Show>

          <Show when={props.mode !== "missing-invite"}>
            <h2>{isJoin() ? t("auth.join.title") : t("auth.login.title")}</h2>
            <p class="auth__hint">{isJoin() ? t("auth.join.hint") : t("auth.login.hint")}</p>

            <form class="form" onSubmit={submit}>
              <label class="field">
                <span class="field__label">{t("auth.name")}</span>
                <input
                  class="input"
                  name="display_name"
                  autocomplete="username"
                  maxlength={64}
                  required
                  value={displayName()}
                  onInput={(event) => setDisplayName(event.currentTarget.value)}
                />
              </label>
              <label class="field">
                <span class="field__label">{t("auth.password")}</span>
                <input
                  class="input"
                  name="password"
                  type="password"
                  autocomplete={isJoin() ? "new-password" : "current-password"}
                  required
                  value={password()}
                  onInput={(event) => setPassword(event.currentTarget.value)}
                />
                <span class="field__hint">{t("auth.password.hint")}</span>
              </label>

              <Show when={error()}>
                {(reason) => (
                  <p class="form__error" role="alert">
                    {messageFor(reason())}
                  </p>
                )}
              </Show>

              <button class="btn btn--primary btn--wide" type="submit" disabled={pending()}>
                {pending()
                  ? t("auth.working")
                  : isJoin()
                    ? t("auth.join.action")
                    : t("auth.login.action")}
              </button>
            </form>
          </Show>

          <p class="auth__fine">{t("auth.fine")}</p>
        </div>
      </section>

      <div class="auth__decor auth__decor--bottom" aria-hidden="true">
        <BotAvatar name="Halo" class="auth__shape auth__shape--4" />
        <BotAvatar name="Kai" class="auth__shape auth__shape--5" />
        <BotAvatar name="Echo" class="auth__shape auth__shape--6" />
      </div>
    </div>
  );
}

function messageFor(reason: unknown): string {
  if (reason instanceof ApiError) {
    if (reason.code === "not_found") return t("error.invitation");
    if (reason.code === "unauthorized") return t("error.credentials");
    if (reason.code === "rate_limited") return t("error.rate");
    if (reason.code === "conflict") return t("error.conflict");
    if (reason.code === "invalid_argument" && /password/i.test(reason.message)) {
      return t("error.password");
    }
    if (reason.code === "invalid_argument") return t("error.invalid");
    return t("error.generic");
  }
  if (reason instanceof TypeError) return t("error.unreachable");
  return t("error.generic");
}
