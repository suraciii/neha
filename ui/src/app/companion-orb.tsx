/* @refresh reload */
import "@/shared/styles/base.css";
import { render } from "@solidjs/web";

import { CompanionOrb } from "@/pages/companion-orb";
import { hydrateDesktopPreferences } from "@/shared/desktop";
import { applyRequestedLocale, useCatalogs } from "@/shared/i18n";
import { installInputModality } from "@/shared/lib/interaction";

installInputModality();

const root = document.getElementById("root");
if (!root) throw new Error("The root element is missing.");

const requestedLocale = new URLSearchParams(window.location.search).get("locale");
if (requestedLocale === "en-US" || requestedLocale === "zh-CN") {
  applyRequestedLocale(requestedLocale);
}

void hydrateDesktopPreferences()
  .then(() => useCatalogs("core"))
  .then(
    () => render(() => <CompanionOrb />, root),
    () => render(() => <CompanionOrb />, root),
  );
