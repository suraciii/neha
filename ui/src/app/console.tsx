/* @refresh reload */
import "@/shared/styles/base.css";
import { render } from "@solidjs/web";

import ConsoleApp from "@/pages/console";
import { hydrateDesktopPreferences } from "@/shared/desktop";
import { useCatalogs } from "@/shared/i18n";
import { installPreloadReload, installPromptCapture } from "@/shared/lib/browser";
import { installInputModality, watchViewportHeight } from "@/shared/lib/interaction";
import FaultBoundary from "@/shared/ui/FaultBoundary";

installPreloadReload();
watchViewportHeight();
installInputModality();
// The Console opens the same Get the app dialog, so it holds the browser's
// install offer too; without this the one-tap button never appears there.
installPromptCapture();
const root = document.getElementById("root");
if (!root) throw new Error("The root element is missing.");

// The Deployment root renders the Console and the shared shell surfaces,
// never the main client's Chat copy.
// A language chunk that cannot load still renders the shell with key fallbacks.
void hydrateDesktopPreferences()
  .then(() => useCatalogs("core", "console"))
  .then(
    () =>
      render(
        () => (
          <FaultBoundary>
            <ConsoleApp />
          </FaultBoundary>
        ),
        root,
      ),
    () =>
      render(
        () => (
          <FaultBoundary>
            <ConsoleApp />
          </FaultBoundary>
        ),
        root,
      ),
  );
