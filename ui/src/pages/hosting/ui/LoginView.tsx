import { type Accessor, Show } from "solid-js";
import { t } from "@/shared/i18n";

export interface LoginViewProps {
  /** The email signal created by createJoinFlow. */
  email: Accessor<string>;
  /** The email setter created by createJoinFlow. */
  setEmail: (value: string) => void;
  /** The password signal created by createJoinFlow. */
  password: Accessor<string>;
  /** The password setter created by createJoinFlow. */
  setPassword: (value: string) => void;
  /** HostApp's shared submission guard. */
  busy: Accessor<boolean>;
  /** HostApp's return-to-Space signal, read by the hint's Show. */
  returnSpaceId: Accessor<string>;
  /** HostApp's failed-return signal, read by the hint's Show. */
  returnFailed: Accessor<boolean>;
  /** HostApp's admin-route signal, read by the admin hint's Show. */
  admin: Accessor<boolean>;
  /** HostApp's login submit handler, passed by reference. */
  onSubmit: (event: SubmitEvent) => void;
}

export default function LoginView(props: LoginViewProps) {
  return (
    <section class="host__card">
      <h1>{t("host.login.title")}</h1>
      <p class="host__muted">{t("host.login.hint")}</p>
      <Show when={props.returnSpaceId()}>
        <p class="host__muted">
          {props.returnFailed() ? t("host.login.return_failed") : t("host.login.return_hint")}
        </p>
      </Show>
      <Show when={props.admin()}>
        <p class="host__muted">{t("host.admin.login_hint")}</p>
      </Show>
      <form onSubmit={props.onSubmit}>
        <label class="field">
          <span class="field__label">{t("host.email")}</span>
          <input
            class="input"
            type="email"
            value={props.email()}
            onInput={(event) => props.setEmail(event.currentTarget.value)}
            autocomplete="email"
            required
          />
        </label>
        <label class="field">
          <span class="field__label">{t("host.password")}</span>
          <input
            class="input"
            type="password"
            value={props.password()}
            onInput={(event) => props.setPassword(event.currentTarget.value)}
            autocomplete="current-password"
            required
          />
        </label>
        <button class="btn btn--primary" type="submit" disabled={props.busy()}>
          {props.busy() ? t("host.working") : t("host.login.action")}
        </button>
      </form>
      <a class="host__forgot" href="/reset">
        {t("host.login.forgot")}
      </a>
    </section>
  );
}
