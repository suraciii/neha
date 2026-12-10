/* @refresh reload */
import "@/shared/styles/base.css";
import { render } from "@solidjs/web";

import HostApp from "@/pages/hosting";
import { useCatalogs } from "@/shared/i18n";

const root = document.getElementById("root");
if (!root) throw new Error("The root element is missing.");

// The Deployment root renders the Host pages and the shared shell surfaces,
// never the main client's Chat copy.
void useCatalogs("core", "host").then(() => render(() => <HostApp />, root));
