import { createSignal, Show } from "solid-js";
import type { HostAccount } from "@/shared/api";
import { api } from "@/shared/http";
import { t } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import { Field, Input } from "@/shared/ui/Field";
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
      <Banner tone="info">
        {t("auth.spaceInvite.nameTakenHint", { account: accountLabel(props.account) })}
      </Banner>
      <Field label={t("auth.spaceInvite.alternateName")}>
        <Input
          name="alternate_name"
          autocomplete="name"
          maxlength={64}
          required
          disabled={pending()}
          value={name()}
          onInput={(event) => setName(event.currentTarget.value)}
        />
      </Field>
      <Show when={error()}>{(message) => <Banner tone="error">{message()}</Banner>}</Show>
      <Button variant="primary" wide type="submit" disabled={pending()}>
        {pending() ? t("auth.working") : t("auth.spaceInvite.joinWithName")}
      </Button>
    </form>
  );
}
