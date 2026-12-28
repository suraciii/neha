import { createSignal, Show } from "solid-js";
import type { DeploymentConfig, HostAccount } from "@/shared/api";
import { api } from "@/shared/http";
import { t } from "@/shared/i18n";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import { Field, Input } from "@/shared/ui/Field";
import PasswordInput from "@/shared/ui/PasswordInput";
import AuthShell from "./AuthShell";
import { authHomeHref, clearFragment, entryError, identifierLabel } from "./model";

export interface SetupViewProps {
  config: DeploymentConfig | null;
  token: string;
  onAuthed: (account: HostAccount) => void | Promise<void>;
}

export default function SetupView(props: SetupViewProps) {
  const [identifier, setIdentifier] = createSignal("");
  const [displayName, setDisplayName] = createSignal("");
  const [password, setPassword] = createSignal("");
  const [editedToken, setEditedToken] = createSignal<string | null>(null);
  const tokenDraft = () => editedToken() ?? props.token;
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
      if ("authenticator_required" in result || "totp_required" in result) {
        setError(alreadyInitialized());
        return;
      }
      clearFragment();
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
    <AuthShell title={title()} hint={hint()} homeHref={authHomeHref(props.config)}>
      <form
        class="form"
        aria-busy={pending() ? "true" : "false"}
        onSubmit={(event) => void submit(event)}
      >
        <Show when={tokenDraft().trim() === ""}>
          <Banner tone="error">{t("auth.setup.missingToken")}</Banner>
        </Show>
        <Show when={props.config?.ux_mode === "multi" || props.token.trim() === ""}>
          <Field label={t("auth.setup.token")}>
            <Input
              class="mono"
              name="setup_token"
              autocomplete="one-time-code"
              autocapitalize="none"
              spellcheck={false}
              required
              disabled={pending()}
              value={tokenDraft()}
              onInput={(event) => setEditedToken(event.currentTarget.value)}
            />
          </Field>
        </Show>
        <Field label={identifierLabel(props.config)}>
          <Input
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
        </Field>
        <Show when={hosted()}>
          <Field label={t("auth.displayName")}>
            <Input
              name="display_name"
              autocomplete="name"
              maxlength={64}
              required
              disabled={pending()}
              value={displayName()}
              onInput={(event) => setDisplayName(event.currentTarget.value)}
            />
          </Field>
        </Show>
        <Field label={t("auth.password")} hint={t("auth.password.hint")}>
          <PasswordInput
            name="password"
            autocomplete="new-password"
            minlength={8}
            required
            disabled={pending()}
            value={password()}
            onInput={(event) => setPassword(event.currentTarget.value)}
            showLabel={t("common.showSecret")}
            hideLabel={t("common.hideSecret")}
          />
        </Field>
        <Show when={error()}>{(message) => <Banner tone="error">{message()}</Banner>}</Show>
        <Button
          variant="primary"
          wide
          type="submit"
          disabled={pending() || tokenDraft().trim() === ""}
        >
          {pending() ? t("auth.working") : action()}
        </Button>
      </form>
    </AuthShell>
  );
}
