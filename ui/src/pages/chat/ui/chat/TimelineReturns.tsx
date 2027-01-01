import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import { TimelineTooltipButton } from "./TimelineBits";
import type { MessageTimelineController } from "./useMessageTimeline";

export interface TimelineReturnsProps {
  timeline: MessageTimelineController;
  /** The A5 phone entry: one round jump above the composer, no text line. */
  mobile?: boolean;
}

// The single Chat's reading entries above the composer: either the way back
// to the earlier place, or the way to the latest Messages. Desktop keeps the
// in-flow row; the phone renders the same actions in the bottom dock.
export default function TimelineReturns(props: TimelineReturnsProps) {
  const timeline = () => props.timeline;
  const shown = () =>
    timeline().returnPoint() !== null ||
    timeline().showLatest() ||
    timeline().readingNote() !== null;
  const jumpLabel = () =>
    timeline().hasNew() ? t("chat.follow.newMessagesAria") : t("chat.follow.backToLatest");

  if (props.mobile) {
    return (
      <>
        <Show when={shown()}>
          <Show
            when={timeline().returnPoint() !== null}
            fallback={
              <Show when={timeline().showLatest()}>
                <TimelineTooltipButton
                  class="chat__return chat__return--jump jump"
                  data-chat-return={timeline().hasNew() ? "new" : "latest"}
                  data-chat-return-state={timeline().hasNew() ? "new" : undefined}
                  label={jumpLabel()}
                  onClick={() => timeline().goLatest()}
                >
                  <Icon name="arrow-down" size="md" />
                  <Show when={timeline().hasNew()}>
                    <span class="chat__return-dot" aria-hidden="true" />
                  </Show>
                </TimelineTooltipButton>
              </Show>
            }
          >
            <TimelineTooltipButton
              class="chat__return chat__return--previous"
              data-chat-return="previous"
              label={t("chat.return.previous")}
              onClick={(event) => void timeline().returnToPlace(event.currentTarget)}
            >
              <Icon name="arrow-left" size="sm" />
              <span>{t("chat.return.previous")}</span>
              <Show when={timeline().hasNew()}>
                <span class="chat__return-dot" aria-hidden="true" />
              </Show>
            </TimelineTooltipButton>
          </Show>
          <Show when={timeline().readingNote()}>
            {(note) => (
              <span class="chat__returns-note" role="status">
                {t(note())}
              </span>
            )}
          </Show>
        </Show>
        <span class="sr-only" role="status" aria-live="polite">
          {timeline().hasNew() ? t("chat.follow.newMessages") : ""}
        </span>
      </>
    );
  }

  return (
    <>
      <Show when={shown()}>
        <div class="chat__returns">
          <Show
            when={timeline().returnPoint() !== null}
            fallback={
              <Show when={timeline().showLatest()}>
                <TimelineTooltipButton
                  class="chat__return"
                  data-chat-return={timeline().hasNew() ? "new" : "latest"}
                  data-chat-return-state={timeline().hasNew() ? "new" : undefined}
                  label={jumpLabel()}
                  onClick={() => timeline().goLatest()}
                >
                  <Icon name="arrow-down" size="sm" />
                  <span>
                    {timeline().hasNew()
                      ? t("chat.follow.newMessages")
                      : t("chat.follow.backToLatest")}
                  </span>
                </TimelineTooltipButton>
              </Show>
            }
          >
            <TimelineTooltipButton
              class="chat__return"
              data-chat-return="previous"
              label={t("chat.return.previous")}
              onClick={(event) => void timeline().returnToPlace(event.currentTarget)}
            >
              <Icon name="arrow-left" size="sm" />
              <span>{t("chat.return.previous")}</span>
            </TimelineTooltipButton>
            <Show when={timeline().hasNew()}>
              <span class="chat__returns-note" data-chat-return-state="new">
                {t("chat.follow.newMessages")}
              </span>
            </Show>
          </Show>
          <Show when={timeline().readingNote()}>
            {(note) => (
              <span class="chat__returns-note" role="status">
                {t(note())}
              </span>
            )}
          </Show>
        </div>
      </Show>
      <span class="sr-only" role="status" aria-live="polite">
        {timeline().hasNew() ? t("chat.follow.newMessages") : ""}
      </span>
    </>
  );
}
