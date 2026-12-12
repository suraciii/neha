import { createSignal, Show } from "solid-js";
import { api, type HostAccount } from "@/shared/api";
import { t } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import { accountLabel, entryError, openAnswer } from "./model";

export default function AlternateSpaceNameForm(props: { token: string; account: HostAccount }) {
  const [name, setName] = createSignal("");
  const [pending, setPending] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (pending() || name().trim() === "") return;
    setPending(true);
    setError(null);
    try {
      const answer = await api.acceptSpaceInvitation(props.token, name().trim());
      // A pending desktop approval named its code in this page's query; the
      // recovered acceptance returns there instead of opening the Space.
      const deviceCode = new URLSearchParams(window.location.search).get("device")?.trim() ?? "";
      if (deviceCode !== "") {
        browserLocation.assign(`/device?code=${encodeURIComponent(deviceCode)}`);
        return;
      }
      openAnswer(answer.url);
    } catch (reason) {
      setError(entryError(reason, "space-invite"));
    } finally {
      setPending(false);
    }
  }

  return (
    <form
      class="form"
      aria-busy={pending() ? "true" : "false"}
      onSubmit={(event) => void submit(event)}
    >
      <p class="auth__status" role="status">
        {t("auth.spaceInvite.nameTakenHint", { account: accountLabel(props.account) })}
      </p>
      <label class="field">
        <span class="field__label">{t("auth.spaceInvite.alternateName")}</span>
        <input
          class="input"
          name="alternate_name"
          autocomplete="name"
          maxlength={64}
          required
          disabled={pending()}
          value={name()}
          onInput={(event) => setName(event.currentTarget.value)}
        />
      </label>
      <Show when={error()}>
        {(message) => (
          <p class="form__error" role="alert">
            {message()}
          </p>
        )}
      </Show>
      <button class="btn btn--primary btn--wide" type="submit" disabled={pending()}>
        {pending() ? t("auth.working") : t("auth.spaceInvite.joinWithName")}
      </button>
    </form>
  );
}
