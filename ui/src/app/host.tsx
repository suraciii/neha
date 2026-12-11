/* @refresh reload */
import "@/shared/styles/base.css";
import { render } from "@solidjs/web";

import HostApp from "@/pages/hosting";
import { useCatalogs } from "@/shared/i18n";
import { installPreloadReload } from "@/shared/lib/pwa";

installPreloadReload();
const root = document.getElementById("root");
if (!root) throw new Error("The root element is missing.");

// The Deployment root renders the Host pages and the shared shell surfaces,
// never the main client's Chat copy.
// A language chunk that cannot load still renders the shell with key fallbacks.
void useCatalogs("core", "host").then(
  () => render(() => <HostApp />, root),
  () => render(() => <HostApp />, root),
);
