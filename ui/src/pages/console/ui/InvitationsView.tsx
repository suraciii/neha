//! The Console's Invitations section.
//!
//! A Hosted Deployment receives Space invitations from other Spaces in the
//! same Deployment. Until the Control Plane keeps a received-invitation
//! inbox, this section offers the one path every Deployment supports: paste a
//! link a Space Owner or Admin sent, checked against this Deployment's root
//! origin before the browser leaves.
import { createSignal, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { readInvitationLink } from "@/shared/lib/domain";
import type { ConsoleCapabilities } from "../model/hostTypes";

export interface InvitationsViewProps {
  capabilities: ConsoleCapabilities;
  rootOrigin: string;
  onJoin: (url: string) => void;
}

export default function InvitationsView(props: InvitationsViewProps) {
  const [draft, setDraft] = createSignal("");
  const [error, setError] = createSignal<string | null>(null);
  let field: HTMLInputElement | undefined;

  const domain = () => {
    try {
      return new URL(props.rootOrigin).host;
    } catch {
      return props.rootOrigin;
    }
  };

  function submit(event: SubmitEvent) {
    event.preventDefault();
    const link = readInvitationLink(draft(), props.rootOrigin);
    if (link === null) {
      setError(t("console.invitations.link.error", { domain: domain() }));
      queueMicrotask(() => field?.focus());
      return;
    }
    setError(null);
    props.onJoin(link.url);
  }

  return (
    <section class="host__section" aria-labelledby="console-invitations-title">
      <div class="host__spaces-head">
        <div class="host__spaces-title">
          <h1 id="console-invitations-title" tabindex="-1">
            {t("console.invitations.title")}
          </h1>
          <span class="host__muted">{t("console.invitations.hint")}</span>
        </div>
      </div>

      <section class="host__section" aria-labelledby="console-received-invitations-title">
        <h2 id="console-received-invitations-title">{t("console.invitations.received.title")}</h2>
        <p class="host__muted">{t("console.invitations.received.empty")}</p>
      </section>

      <section class="host__section" aria-labelledby="console-invitation-link-title">
        <h2 id="console-invitation-link-title">{t("console.invitations.link.title")}</h2>
        <p class="host__muted">{t("console.invitations.link.hint")}</p>
        <form class="host__invite-form" onSubmit={submit}>
          <label class="field">
            <span class="field__label">{t("console.invitations.link.label")}</span>
            <input
              class="input"
              type="text"
              inputmode="url"
              autocomplete="off"
              spellcheck={false}
              ref={field}
              aria-invalid={error() === null ? undefined : "true"}
              placeholder={t("console.invitations.link.placeholder")}
              value={draft()}
              onInput={(event) => {
                setDraft(event.currentTarget.value);
                setError(null);
              }}
            />
          </label>
          <button class="btn btn--primary" type="submit">
            {t("console.invitations.link.action")}
          </button>
          <Show when={error()}>
            <p class="host__error host__invite-hint" role="alert">
              {error()}
            </p>
          </Show>
        </form>
      </section>
    </section>
  );
}
