import { createEffect, Show } from "solid-js";
import type { Commands, FileSummary } from "@/shared/api";
import { t } from "@/shared/i18n";
import { createProcessList, type ProcessSessionItem } from "@/shared/lib/computers";
import { BackgroundProcessSection } from "@/shared/ui/BackgroundProcesses";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import ComputerFiles from "./ComputerFiles";
import type { WorkbenchTab, WorkbenchView } from "./screenSupport";

// The Screen workbench's process rows. createProcessList already owns the one
// watchProcessChanges subscription for this Commands object, so the panel only
// hands it the Computer and mirrors the rows for the Processes tab.
export function ScreenProcessList(props: {
  commands: Commands;
  computer: string;
  onItems: (items: ProcessSessionItem[]) => void;
  onRefresh: (refresh: (() => void) | null) => void;
}) {
  const list = createProcessList(props.commands, () => ({ computer: props.computer }));
  createEffect(
    () => list.items(),
    (items) => {
      props.onItems(items);
    },
  );
  createEffect(
    () => ({ refresh: list.refresh, onRefresh: props.onRefresh, onItems: props.onItems }),
    ({ refresh, onRefresh, onItems }) => {
      onRefresh(refresh);
      return () => {
        onRefresh(null);
        onItems([]);
      };
    },
  );
  return null;
}

// The workbench sheet over a watched picture: the Computer's processes and the
// Chat's own files. It owns only the sheet's layout; which tab is valid and how
// its content is read stay with the panel.
export default function ScreenWorkbench(props: {
  id: string;
  view: WorkbenchView;
  items: WorkbenchTab[];
  commands?: Commands;
  computer?: string;
  processItems: ProcessSessionItem[];
  files?: Record<string, FileSummary>;
  processesAvailable: boolean;
  filesAvailable: boolean;
  onSelect: (view: WorkbenchView) => void;
  onRefreshProcesses: () => void;
}) {
  return (
    <section class="screen__workbench" id={props.id} aria-label={t("screen.workbench.title")}>
      <div class="screen__workbench-head">
        <SegmentedControl<WorkbenchView>
          class="screen__workbench-tabs"
          label={t("screen.workbench.title")}
          value={props.view}
          items={props.items}
          onChange={props.onSelect}
        />
      </div>
      <div class="screen__workbench-body">
        <Show
          when={props.view === "processes" && props.processesAvailable ? props.commands : undefined}
        >
          {(commands) => (
            <BackgroundProcessSection
              items={props.processItems}
              commands={commands()}
              onChanged={props.onRefreshProcesses}
              resetKey={props.computer}
            />
          )}
        </Show>
        <Show when={props.view === "files" && props.filesAvailable}>
          <ComputerFiles files={props.files} />
        </Show>
      </div>
    </section>
  );
}
