import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";

// The return bar shown while the triage deck is suspended behind a full
// conversation or another shell screen. The deck reports whether its current
// card was really handled; a temporarily unconfirmed card keeps this neutral.
export default function TriageReturnBar(props: {
  currentHandled: boolean;
  remaining: number;
  onResume: () => void;
}) {
  return (
    <div class="triage-return" data-triage-return data-inert-exempt role="status">
      <button type="button" class="triage-return__button" onClick={props.onResume}>
        <Icon name="arrow-left" size="sm" />
        <span>
          <Show
            when={props.currentHandled}
            fallback={
              props.remaining > 0
                ? t("triage.return.resume", { count: props.remaining })
                : t("triage.return.resumeZero")
            }
          >
            {props.remaining > 0
              ? t("triage.return.handledNext", { count: props.remaining })
              : t("triage.return.handledDone")}
          </Show>
        </span>
      </button>
    </div>
  );
}
