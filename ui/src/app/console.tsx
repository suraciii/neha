/* @refresh reload */
import "@/shared/styles/base.css";
import { render } from "@solidjs/web";

import ConsoleApp from "@/pages/console";
import { hydrateDesktopPreferences } from "@/shared/desktop";
import { useCatalogs } from "@/shared/i18n";
import { installPreloadReload } from "@/shared/lib/browser";

installPreloadReload();
const root = document.getElementById("root");
if (!root) throw new Error("The root element is missing.");

// The Deployment root renders the Console and the shared shell surfaces,
// never the main client's Chat copy.
// A language chunk that cannot load still renders the shell with key fallbacks.
void hydrateDesktopPreferences()
  .then(() => useCatalogs("core", "console"))
  .then(
    () => render(() => <ConsoleApp />, root),
    () => render(() => <ConsoleApp />, root),
  );
