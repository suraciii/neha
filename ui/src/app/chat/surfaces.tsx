// The host-composed surfaces the Chat page renders: the setup step belongs to
// pages/setup and the panel resizer to the app shell, and the workspace failure
// is the shell's fallback for the main area. The page may not import any of
// them, so the host builds the elements here and hands them over as ports.
import type { Accessor } from "solid-js";
import PaneResizer from "@/app/shell/PaneResizer";
import type { createPaneWidths } from "@/app/shell/paneWidths";
import { type ChatShellPorts, WorkspaceFailure } from "@/pages/chat";
import { SetupPage } from "@/pages/setup";
import type {
  Account,
  CatalogPreview,
  CatalogVendor,
  ProviderPreviewResult,
  ProviderProtocol,
  ProviderTestResult,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import type {
  CustomProviderInput,
  ProviderConnectInput,
  ProviderPreviewInput,
} from "@/shared/ui/ProviderConnectForm";

// The values the host already holds for the setup step and the shell fallback.
export interface ChatSurfacesDeps {
  account: Accessor<Account>;
  vendors: Accessor<CatalogVendor[]>;
  // A Provider write is on its way: Setup keeps its form busy.
  providerBusy: Accessor<boolean>;
  // The shell's own read failure, in the User's words.
  error: Accessor<string | null>;
  // How the workspace's last read ended, and its retry.
  readFailed: Accessor<boolean>;
  shellBusy: Accessor<boolean>;
  retryWorkspace: () => void;
  connectVendor: (input: ProviderConnectInput) => Promise<boolean>;
  connectProvider: (input: CustomProviderInput) => Promise<boolean>;
  previewCatalog: (vendor: string, protocol: ProviderProtocol | null) => Promise<CatalogPreview>;
  previewProvider: (input: ProviderPreviewInput) => Promise<ProviderPreviewResult>;
  testProvider: (input: {
    baseUrl: string;
    apiKey: string;
    protocol: ProviderProtocol;
    model?: string;
  }) => Promise<ProviderTestResult>;
  paneWidths: ReturnType<typeof createPaneWidths>;
}

export function createChatSurfaces(deps: ChatSurfacesDeps): ChatShellPorts["surfaces"] {
  return {
    setup: (
      <SetupPage
        account={deps.account()}
        vendors={deps.vendors()}
        busy={deps.providerBusy()}
        error={deps.error()}
        readFailed={deps.readFailed()}
        onRetryWorkspace={deps.retryWorkspace}
        onConnectVendor={deps.connectVendor}
        onProvider={deps.connectProvider}
        onPreviewCatalog={deps.previewCatalog}
        onPreviewProvider={deps.previewProvider}
        onTestProvider={deps.testProvider}
      />
    ),
    failure: <WorkspaceFailure busy={deps.shellBusy()} onRetry={deps.retryWorkspace} />,
    resizer: (onClose) => (
      <PaneResizer
        side="panel"
        layout={deps.paneWidths}
        controls="bot-overview"
        label={t("pane.overview")}
        hint={t("pane.hint")}
        valueText={(width) => t("pane.width", { width })}
        onClose={onClose}
      />
    ),
  };
}
