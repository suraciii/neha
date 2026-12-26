// The host-composed surfaces the Chat page renders: the panel resizer belongs
// to the app shell, and the workspace failure is the shell's fallback for the
// main area. The page may not import either of them, so the host builds the
// elements here and hands them over as ports.
import type { Accessor } from "solid-js";
import PaneResizer from "@/app/shell/PaneResizer";
import type { createPaneWidths } from "@/app/shell/paneWidths";
import { type ChatShellPorts, WorkspaceFailure } from "@/pages/chat";
import { t } from "@/shared/i18n";

// The values the host already holds for the shell fallback and the resizer.
export interface ChatSurfacesDeps {
  shellBusy: Accessor<boolean>;
  retryWorkspace: () => void;
  paneWidths: ReturnType<typeof createPaneWidths>;
}

export function createChatSurfaces(deps: ChatSurfacesDeps): ChatShellPorts["surfaces"] {
  return {
    failure: <WorkspaceFailure busy={deps.shellBusy()} onRetry={deps.retryWorkspace} />,
    resizer: (onClose, options) => (
      <PaneResizer
        side="panel"
        layout={deps.paneWidths}
        controls={options?.controls ?? "bot-overview"}
        label={options?.label ?? t("pane.overview")}
        hint={t("pane.hint")}
        valueText={(width) => t("pane.width", { width })}
        onClose={onClose}
      />
    ),
  };
}
