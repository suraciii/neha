import { t } from "@/shared/i18n";
import type { SegmentedItem } from "@/shared/ui/SegmentedControl";
import { type GroupMainView, groupViewTabValues, groupViewThreadsDot } from "../../model/groupView";

export function groupViewItems(input: {
  hasTasks: boolean;
  groupView: GroupMainView;
  hasWaitingThread: boolean;
  unreadThreadCount: number;
}): SegmentedItem<GroupMainView>[] {
  return groupViewTabValues({ hasTasks: input.hasTasks, groupView: input.groupView }).map(
    (value) => {
      const dot =
        value === "threads"
          ? groupViewThreadsDot({
              groupView: input.groupView,
              hasWaitingThread: input.hasWaitingThread,
              unreadThreadCount: input.unreadThreadCount,
            })
          : undefined;
      return {
        value,
        label:
          value === "stream"
            ? t("group.view.chat")
            : value === "threads"
              ? t("group.threads.label")
              : t("group.view.board"),
        ...(dot
          ? {
              dot,
              dotLabel:
                dot === "waiting" ? t("group.directory.waiting") : t("group.threads.newReplies"),
            }
          : {}),
      };
    },
  );
}
