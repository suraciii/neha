/* @refresh reload */
import "@/shared/styles/base.css";
import { render } from "@solidjs/web";

import SpacesMenu from "@/pages/spaces";
import { useCatalogs } from "@/shared/i18n";

const root = document.getElementById("root");
if (!root) throw new Error("The root element is missing.");

// The Spaces menu renders only the shared shell surfaces, so it never downloads
// the main client's copy or the other language.
// A language chunk that cannot load still renders the shell with key fallbacks.
void useCatalogs("core").then(
  () => render(() => <SpacesMenu />, root),
  () => render(() => <SpacesMenu />, root),
);
