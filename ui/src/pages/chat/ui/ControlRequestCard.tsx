import { Show } from "solid-js";

import { t } from "@/shared/i18n";
import BotAvatar, { type BotColour, type BotShape } from "@/shared/ui/BotAvatar";

interface ControlRequestCardProps {
  // The Bot that asks.
  botName: string;
  // The same picture the Chat header and Approval Cards draw.
  botPicture?: { shape: BotShape; colour: BotColour; value?: number | null };
  // What the User should do, in the Bot's words.
  text: string | null;
  // The User already accepted the request and has not taken the screen yet.
  // The Card stays answerable: Take control claims the screen, Not now
  // withdraws the acceptance.
  accepted: boolean;
  // The answer is on its way to the Space.
  pending: boolean;
  // This client can reach a Screen it may claim. A same-machine or read-only
  // Local client keeps Not now but cannot accept a request it cannot finish.
  canControl: boolean;
  // A retained Chat whose Bot is no longer available shows details only.
  readOnly?: boolean;
  onDecide: (takeControl: boolean) => void;
}

// The Card a Run waits in when its Bot asks the User to take over the screen.
//
// The two answers are the whole choice: Take control gives the User the
// keyboard and mouse until I'm done, and Not now lets the Bot continue
// without them. The Card stays until the Space answers.
export default function ControlRequestCard(props: ControlRequestCardProps) {
  return (
    <article class="msg msg--bot approval controlRequest" aria-live="polite">
      <BotAvatar
        name={props.botName}
        shape={props.botPicture?.shape}
        colour={props.botPicture?.colour}
        value={props.botPicture?.value ?? undefined}
        size="sm"
      />
      <div class="msg__body">
        <div class="approval__head">
          <b>{props.botName}</b>
          <span>{t("chat.controlRequest.heading")}</span>
        </div>
        <p class="controlRequest__text">{props.text || t("chat.controlRequest.text")}</p>
        <Show when={props.accepted && !props.readOnly}>
          <p class="controlRequest__note">{t("chat.controlRequest.accepted")}</p>
        </Show>
        <Show when={!props.canControl && !props.readOnly}>
          <p class="controlRequest__note" role="status">
            {t("chat.controlRequest.unavailable")}
          </p>
        </Show>
        <Show
          when={!props.readOnly}
          fallback={
            <p class="approval__reason" role="status">
              {t("roster.noLongerAvailable")}
            </p>
          }
        >
          <div class="approval__actions">
            <button
              class="btn btn--primary"
              type="button"
              disabled={props.pending || !props.canControl}
              onClick={() => props.onDecide(true)}
            >
              {t("chat.controlRequest.take")}
            </button>
            <button
              class="btn btn--quiet"
              type="button"
              disabled={props.pending}
              onClick={() => props.onDecide(false)}
            >
              {t("chat.controlRequest.notNow")}
            </button>
          </div>
        </Show>
      </div>
    </article>
  );
}
