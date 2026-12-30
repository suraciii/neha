import { Show } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type { BotPicture } from "@/shared/api";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import "./ApprovalCard.css";

interface ControlRequestCardProps {
  // The Bot that asks.
  botName: string;
  // The same picture the Chat header and Approval Cards draw.
  botPicture?: BotPicture | null;
  // The attention identity of the control request, when it is waiting.
  waitId?: string;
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
  // The Local Computer has no screen-control channel. The User handles the
  // task directly and answers that it is done; no Screen claim follows.
  localAssistance?: boolean;
  // A retained Chat whose Bot is no longer available shows details only.
  readOnly?: boolean;
  onDecide: (takeControl: boolean, localAssistance?: boolean) => void;
}

// The Card a Run waits in when its Bot asks the User to take over the screen.
//
// Hosted Take control gives the User the keyboard and mouse until they are
// done. A Local Computer without screen control instead asks the User to do
// the requested step directly and say they finished. Not now lets the Bot
// continue without them. The Card stays until the Space answers.
export default function ControlRequestCard(props: ControlRequestCardProps) {
  return (
    <article
      class="approval control-request"
      data-wait-card={props.waitId}
      tabindex="-1"
      aria-live="polite"
    >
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
            {props.botName} ·{" "}
            {t(
              props.localAssistance
                ? "chat.controlRequest.localHeading"
                : "chat.controlRequest.heading",
            )}
          </h2>
        </div>
      </header>
      <p class="control-request__text">
        {props.text ||
          t(props.localAssistance ? "chat.controlRequest.localText" : "chat.controlRequest.text")}
      </p>
      <Show when={!props.localAssistance && props.accepted && !props.readOnly}>
        <p class="control-request__note">{t("chat.controlRequest.accepted")}</p>
      </Show>
      <Show when={!props.localAssistance && !props.canControl && !props.readOnly}>
        <p class="control-request__note" role="status">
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
          <Button
            variant="primary"
            disabled={props.pending || (!props.localAssistance && !props.canControl)}
            onClick={() => props.onDecide(true, props.localAssistance)}
          >
            {t(props.localAssistance ? "chat.controlRequest.handled" : "chat.controlRequest.take")}
          </Button>
          <Button disabled={props.pending} onClick={() => props.onDecide(false)}>
            {t("chat.controlRequest.notNow")}
          </Button>
        </div>
      </Show>
    </article>
  );
}
