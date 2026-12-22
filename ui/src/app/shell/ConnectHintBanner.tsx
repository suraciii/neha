import { t } from "@/shared/i18n";
import { currentPushEnvironment, isIos } from "@/shared/lib/browser";
import IconButton from "@/shared/ui/IconButton";

// Shown once after a phone connected through /connect: the browser can install
// the page it is already reading. No native install prompt is used, so the
// hint names the platform's own menu steps instead and says how several
// Spaces share one folder on the Home Screen.
export default function ConnectHintBanner(props: { onDismiss: () => void }) {
  const hint = () =>
    t(isIos(currentPushEnvironment()) ? "connect.homeScreen.ios" : "connect.homeScreen.other");
  return (
    <div class="connect-hint" role="status">
      <p class="connect-hint__text">{t("connect.homeScreen.text")}</p>
      <p class="connect-hint__hint">{hint()}</p>
      <IconButton
        icon="x"
        size="sm"
        class="connect-hint__dismiss"
        label={t("connect.homeScreen.dismiss")}
        onClick={props.onDismiss}
      />
    </div>
  );
}
