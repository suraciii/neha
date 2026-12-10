/* @refresh reload */
import "@/shared/styles/base.css";
import { render } from "@solidjs/web";

import DesktopLauncher from "@/pages/desktop-launcher";
import { useCatalogs } from "@/shared/i18n";

const root = document.getElementById("root");
if (!root) throw new Error("The root element is missing.");

// The launcher renders only the shared shell surfaces, so it never downloads
// the main client's copy or the other language.
// A language chunk that cannot load still renders the shell with key fallbacks.
void useCatalogs("core").then(
  () => render(() => <DesktopLauncher />, root),
  () => render(() => <DesktopLauncher />, root),
);
