import { Show } from "solid-js";

import type { BotPicture } from "@/shared/api";
import { t } from "@/shared/i18n";
import BotAvatar from "@/shared/ui/BotAvatar";
import "./ApprovalCard.css";

interface TakeoverCardProps {
  // The Bot that asks.
  botName: string;
  // The same picture the Chat header and Approval Cards draw.
  botPicture?: BotPicture | null;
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
export default function TakeoverCard(props: TakeoverCardProps) {
  return (
    <article class="approval takeover" tabindex="-1" aria-live="polite">
      <header class="approval__head">
        <BotAvatar
          name={props.botName}
          picture={props.botPicture}
          state={props.readOnly ? "idle" : "waiting"}
          showDot={false}
          size="sm"
        />
        <div class="approval__head-text">
          <h2>
            {props.botName} · {t("chat.takeover.heading")}
          </h2>
        </div>
      </header>
      <p class="takeover__text">{props.text || t("chat.takeover.text")}</p>
      <Show when={props.accepted && !props.readOnly}>
        <p class="takeover__note">{t("chat.takeover.accepted")}</p>
      </Show>
      <Show when={!props.canControl && !props.readOnly}>
        <p class="takeover__note" role="status">
          {t("chat.takeover.unavailable")}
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
            {t("chat.takeover.take")}
          </button>
          <button
            class="btn btn--quiet"
            type="button"
            disabled={props.pending}
            onClick={() => props.onDecide(false)}
          >
            {t("chat.takeover.notNow")}
          </button>
        </div>
      </Show>
    </article>
  );
}
