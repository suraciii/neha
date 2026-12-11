import { t } from "@/shared/i18n";

// Shown once after a phone connected through /connect: the browser can install
// the page it is already reading. No native install prompt is used, so the
// hint names the phone's own menu steps instead.
export default function ConnectHintBanner(props: { onDismiss: () => void }) {
  return (
    <div class="connect-hint" role="status">
      <p class="connect-hint__text">{t("connect.homeScreen.text")}</p>
      <p class="connect-hint__hint">{t("connect.homeScreen.ios")}</p>
      <button class="btn btn--quiet" type="button" onClick={props.onDismiss}>
        {t("connect.homeScreen.dismiss")}
      </button>
    </div>
  );
}
