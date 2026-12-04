import type { Accessor } from "solid-js";
import { t } from "@/shared/i18n";

export interface SetupViewProps {
  /** HostApp's setup-token signal, read at the input binding. */
  token: Accessor<string>;
  /** HostApp's setup-token setter; the page keeps ownership of the draft. */
  setToken: (value: string) => void;
  /** The email signal created by createJoinFlow. */
  email: Accessor<string>;
  /** The email setter created by createJoinFlow. */
  setEmail: (value: string) => void;
  /** The display-name signal created by createJoinFlow. */
  displayName: Accessor<string>;
  /** The display-name setter created by createJoinFlow. */
  setDisplayName: (value: string) => void;
  /** The password signal created by createJoinFlow. */
  password: Accessor<string>;
  /** The password setter created by createJoinFlow. */
  setPassword: (value: string) => void;
  /** HostApp's shared submission guard. */
  busy: Accessor<boolean>;
  /** HostApp's setup submit handler, passed by reference. */
  onSubmit: (event: SubmitEvent) => void;
}

export default function SetupView(props: SetupViewProps) {
  return (
    <section class="host__card">
      <h1>{t("host.setup.title")}</h1>
      <p class="host__muted">{t("host.setup.hint")}</p>
      <form onSubmit={props.onSubmit}>
        <label class="field">
          <span class="field__label">{t("host.setup.token")}</span>
          <input
            class="input"
            value={props.token()}
            onInput={(event) => props.setToken(event.currentTarget.value)}
            autocomplete="one-time-code"
            required
          />
        </label>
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
          <span class="field__label">{t("host.display_name")}</span>
          <input
            class="input"
            value={props.displayName()}
            onInput={(event) => props.setDisplayName(event.currentTarget.value)}
            autocomplete="name"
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
            autocomplete="new-password"
            minlength={8}
            required
          />
        </label>
        <button class="btn btn--primary" type="submit" disabled={props.busy()}>
          {props.busy() ? t("host.working") : t("host.setup.action")}
        </button>
      </form>
    </section>
  );
}
