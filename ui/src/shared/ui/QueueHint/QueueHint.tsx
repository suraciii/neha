import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import type { QueueHintKind } from "@/shared/lib/computers";
import { dataAttrs } from "@/shared/lib/interaction";
import "./QueueHint.css";

export interface QueueHintProps {
  // Which next step the surface offers; the kind is decided by queueHintKind.
  kind: QueueHintKind;
  // A live queued wake shows its continuation note; a failed Run never does.
  live: boolean;
  // Whether sending a Chat message can yield this Run's queue seat and reply
  // immediately. Board Tasks cannot yield, so they show a plain wait sentence.
  canContinueChat?: boolean;
  // The Local Computer the switch sentence names, when it is offered.
  localComputer?: string | null;
  // Opens the Bot's Computer settings without stopping the Run or its queue.
  onUseLocal?: () => void;
  // Opens the Computer add flow without stopping the Run or its queue.
  onAddLocal?: () => void;
  class?: string;
  [key: `data-${string}`]: string | boolean | undefined;
}

// One quiet line under a queued or queue-exhausted Run. It has no frame: the
// sentences are muted text and only the offered next step is a plain text
// button. Its wording and four situations live in one place for every surface.
export default function QueueHint(props: QueueHintProps) {
  const next = () => props.kind !== "leave";
  const liveKey = () =>
    props.canContinueChat === false
      ? "chat.activity.queuedHint.wait"
      : "chat.activity.queuedHint.leave";
  return (
    <Show when={props.live || next()}>
      <p {...dataAttrs(props)} class={["queue-hint", props.class ?? ""].filter(Boolean).join(" ")}>
        <Show when={props.live}>
          <span>{t(liveKey())}</span>
          <Show when={next()}>{t("chat.activity.queuedHint.separator")}</Show>
        </Show>
        <Show when={props.kind === "useLocal"}>
          <span>{t("chat.activity.queuedHint.useLocal.before")}</span>
          <button type="button" class="queue-hint__link" onClick={() => props.onUseLocal?.()}>
            {t("chat.activity.queuedHint.useLocal.link", {
              computer: props.localComputer ?? "",
            })}
          </button>
          <span>{t("chat.activity.queuedHint.useLocal.after")}</span>
        </Show>
        <Show when={props.kind === "addLocal"}>
          <span>{t("chat.activity.queuedHint.addLocal.before")}</span>
          <button type="button" class="queue-hint__link" onClick={() => props.onAddLocal?.()}>
            {t("chat.activity.queuedHint.addLocal.link")}
          </button>
          <span>{t("chat.activity.queuedHint.addLocal.after")}</span>
        </Show>
      </p>
    </Show>
  );
}
