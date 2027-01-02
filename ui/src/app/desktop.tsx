/* @refresh reload */
import "@/shared/styles/base.css";
import { render } from "@solidjs/web";

import DesktopLauncher, {
  LoadErrorView,
  loadErrorRequested,
  RecoveryView,
  recoveryRequested,
} from "@/pages/desktop-launcher";
import { hydrateDesktopPreferences } from "@/shared/desktop";
import { applyRequestedLocale, useCatalogs } from "@/shared/i18n";
import { installInputModality, watchViewportHeight } from "@/shared/lib/interaction";

watchViewportHeight();
installInputModality();
const root = document.getElementById("root");
if (!root) throw new Error("The root element is missing.");

// The Space page lives on its own origin and cannot share localStorage with
// `neha://ui`. The shell forwards the saved UI locale in the query string so
// the launcher renders in the same language as the active Space.
const requestedLocale = new URLSearchParams(window.location.search).get("locale");
if (requestedLocale === "en-US" || requestedLocale === "zh-CN") {
  applyRequestedLocale(requestedLocale);
}
const Page = loadErrorRequested(window.location.search)
  ? LoadErrorView
  : recoveryRequested(window.location.search)
    ? RecoveryView
    : DesktopLauncher;

// The launcher renders only the shared shell surfaces, so it never downloads
// the main client's copy or the other language.
// The URL carries the shell's idea of the language for the first frame; the
// authoritative preference is read next, before any catalog loads. A language
// chunk that cannot load, or a shell that does not answer, still renders the
// shell with key fallbacks.
void hydrateDesktopPreferences()
  .then(() => useCatalogs("core"))
  .then(
    () => render(() => <Page />, root),
    () => render(() => <Page />, root),
  );
