import { createSignal, Show } from "solid-js";
import type { VaultRequest } from "@/shared/api";
import { t } from "@/shared/i18n";
import BotAvatar, { type BotColour, type BotShape } from "@/shared/ui/BotAvatar";
import Icon from "@/shared/ui/Icon";

interface CredentialCardProps {
  request: VaultRequest;
  botName: string;
  botPicture?: { shape: BotShape; colour: BotColour; value?: number | null };
  // The answer for this request is on its way to the Space.
  pending: boolean;
  // Saves the typed value: it leaves with the command and is never kept on this
  // page.
  onSave: (request: VaultRequest, value: string) => void;
  // Answers that the User does not want to save the entry now.
  onDecline: (request: VaultRequest) => void;
  // A retained Chat whose Bot is no longer available shows details only.
  readOnly?: boolean;
}

// One Vault entry a Bot waits for the User to save. The card names the entry,
// says why the Bot asks, and warns where the value goes; the field hides it.
export default function CredentialCard(props: CredentialCardProps) {
  const [value, setValue] = createSignal("");
  const saved = () => props.request.saved === true;
  const declined = () => props.request.declined === true;
  const expired = () => props.request.expired === true;
  const waiting = () => !saved() && !declined() && !expired();
  // A value of spaces may be a real secret, so the page does not trim it; it
  // only refuses to send nothing.
  const blank = () => value() === "";

  function save(event: SubmitEvent) {
    event.preventDefault();
    const typed = value();
    if (props.pending || typed === "" || !waiting()) return;
    // The field clears as soon as the value leaves, so nothing on this page
    // holds it again: the Space seals the only copy it gets.
    setValue("");
    props.onSave(props.request, typed);
  }

  return (
    <article
      class="approval credential"
      aria-live="polite"
      data-request={props.request.request}
      tabindex={-1}
    >
      {/* The card shares the Approval Card's shell and head: a small picture,
          the entry's name as the title, and the line that says what is
          wanted. The Chat header already names the Bot, so the card only
          states what it asks. */}
      <header class="approval__head">
        <BotAvatar
          name={props.botName}
          shape={props.botPicture?.shape}
          colour={props.botPicture?.colour}
          value={props.botPicture?.value ?? undefined}
          size="sm"
        />
        <div class="approval__head-text">
          <h3>{props.request.label}</h3>
          <p class="approval__source">
            {props.botName} {t("chat.credential.heading")}
          </p>
        </div>
      </header>
      <p class="credential__purpose">{props.request.purpose}</p>
      <p class="credential__entry">
        <span>{t("chat.credential.entry")}</span>
        <code class="mono">{props.request.name}</code>
      </p>
      <p class="credential__warning">{t("chat.credential.warning", { name: props.botName })}</p>
      <Show
        when={waiting()}
        fallback={
          <p
            class={`approval__outcome ${declined() && !expired() ? "approval__outcome--denied" : ""} ${expired() ? "approval__outcome--expired" : ""}`}
            role="status"
          >
            <Icon name={expired() ? "clock" : saved() ? "check" : "x"} size="sm" />
            {expired()
              ? t("chat.credential.expired")
              : saved()
                ? t("chat.credential.saved")
                : t("chat.credential.declined")}
          </p>
        }
      >
        <Show
          when={!props.readOnly}
          fallback={
            <p class="approval__reason" role="status">
              {t("roster.noLongerAvailable")}
            </p>
          }
        >
          <form class="credential__form" onSubmit={save}>
            <label class="field">
              <span class="field__label">{t("chat.credential.value")}</span>
              <input
                class="input"
                name="vault_value"
                type="password"
                autocomplete="off"
                spellcheck={false}
                value={value()}
                onInput={(event) => setValue(event.currentTarget.value)}
              />
            </label>
            <div class="approval__actions">
              <button class="btn btn--primary" type="submit" disabled={props.pending || blank()}>
                {t("common.save")}
              </button>
              <button
                class="btn btn--quiet"
                type="button"
                disabled={props.pending || !waiting()}
                onClick={() => props.onDecline(props.request)}
              >
                {t("chat.credential.notNow")}
              </button>
            </div>
          </form>
        </Show>
      </Show>
    </article>
  );
}
