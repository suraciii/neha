import { createSignal, Show } from "solid-js";
import { api, type DeploymentConfig, type HostAccount } from "@/shared/api";
import { t } from "@/shared/i18n";
import AuthShell from "./AuthShell";
import { clearFragment, entryError, identifierLabel } from "./model";

export interface SetupViewProps {
  config: DeploymentConfig | null;
  token: string;
  onAuthed: (account: HostAccount) => void | Promise<void>;
}

export default function SetupView(props: SetupViewProps) {
  const [identifier, setIdentifier] = createSignal("");
  const [displayName, setDisplayName] = createSignal("");
  const [password, setPassword] = createSignal("");
  const [tokenDraft, setTokenDraft] = createSignal(props.token);
  const [pending, setPending] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const hosted = () => props.config?.require_email === true;
  // A multi-Space Deployment sets up the Deployment's first Operator; a
  // single-Space one sets up that Space. The copy follows the same split as
  // the title so a multi-Space setup never promises a Space-specific result.
  const multiSpace = () => props.config?.ux_mode === "multi";
  const title = () => t(multiSpace() ? "auth.setup.title.deployment" : "auth.setup.title.space");
  const hint = () => t(multiSpace() ? "auth.setup.hint.deployment" : "auth.setup.hint");
  const action = () => t(multiSpace() ? "auth.setup.action.deployment" : "auth.setup.action");
  const alreadyInitialized = () =>
    t(multiSpace() ? "auth.setup.alreadyInitialized.deployment" : "auth.setup.alreadyInitialized");

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    const token = tokenDraft().trim();
    if (pending() || token === "") return;
    clearFragment();
    setPending(true);
    setError(null);
    try {
      const result = await api.setup({
        token,
        ...(hosted()
          ? { email: identifier().trim(), display_name: displayName().trim() }
          : { username: identifier().trim() }),
        password: password(),
      });
      if ("totp_required" in result) {
        setError(alreadyInitialized());
        return;
      }
      const account = result;
      setPassword("");
      setDisplayName("");
      await props.onAuthed(account);
    } catch (reason) {
      setError(entryError(reason, "setup", props.config?.require_email));
    } finally {
      setPending(false);
    }
  }

  return (
    <AuthShell title={title()} hint={hint()}>
      <form
        class="form"
        aria-busy={pending() ? "true" : "false"}
        onSubmit={(event) => void submit(event)}
      >
        <Show when={tokenDraft().trim() === ""}>
          <p class="form__error" role="alert">
            {t("auth.setup.missingToken")}
          </p>
        </Show>
        <Show when={props.config?.ux_mode === "multi" || props.token.trim() === ""}>
          <label class="field">
            <span class="field__label">{t("auth.setup.token")}</span>
            <input
              class="input mono"
              name="setup_token"
              autocomplete="one-time-code"
              autocapitalize="none"
              spellcheck={false}
              required
              disabled={pending()}
              value={tokenDraft()}
              onInput={(event) => setTokenDraft(event.currentTarget.value)}
            />
          </label>
        </Show>
        <label class="field">
          <span class="field__label">{identifierLabel(props.config)}</span>
          <input
            class="input"
            name="identifier"
            type={hosted() ? "email" : "text"}
            autocomplete={hosted() ? "email" : "username"}
            autocapitalize="none"
            spellcheck={false}
            required
            disabled={pending()}
            value={identifier()}
            onInput={(event) => setIdentifier(event.currentTarget.value)}
          />
        </label>
        <Show when={hosted()}>
          <label class="field">
            <span class="field__label">{t("auth.displayName")}</span>
            <input
              class="input"
              name="display_name"
              autocomplete="name"
              maxlength={64}
              required
              disabled={pending()}
              value={displayName()}
              onInput={(event) => setDisplayName(event.currentTarget.value)}
            />
          </label>
        </Show>
        <label class="field">
          <span class="field__label">{t("auth.password")}</span>
          <input
            class="input"
            name="password"
            type="password"
            autocomplete="new-password"
            minlength={8}
            required
            disabled={pending()}
            value={password()}
            onInput={(event) => setPassword(event.currentTarget.value)}
          />
          <span class="field__hint">{t("auth.password.hint")}</span>
        </label>
        <Show when={error()}>
          {(message) => (
            <p class="form__error" role="alert">
              {message()}
            </p>
          )}
        </Show>
        <button
          class="btn btn--primary btn--wide"
          type="submit"
          disabled={pending() || tokenDraft().trim() === ""}
        >
          {pending() ? t("auth.working") : action()}
        </button>
      </form>
    </AuthShell>
  );
}
