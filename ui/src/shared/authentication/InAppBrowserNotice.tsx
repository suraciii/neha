import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import { currentClientEnvironment } from "@/shared/lib/browser";
import Banner from "@/shared/ui/Banner";

// Shown above sign-in, invitation, and connect forms when opened inside a
// third-party in-app browser (WeChat, DingTalk, Feishu, etc.): cookies set
// there stay trapped inside that app's WebView, so moving to the system
// browser first avoids signing in twice and unlocks notifications and
// downloads.
export default function InAppBrowserNotice() {
  const message = () => {
    const env = currentClientEnvironment();
    if (!env.inAppBrowser || env.standalone) return null;
    if (env.platform === "ios") return t("auth.inAppBrowser.ios");
    if (env.platform === "android") return t("auth.inAppBrowser.android");
    return t("auth.inAppBrowser.desktop");
  };
  return (
    <Show when={message()}>
      {(text) => (
        <Banner tone="info" class="auth__banner">
          {text()}
        </Banner>
      )}
    </Show>
  );
}
