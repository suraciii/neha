// A Vault page's own title row on a wide pane. A phone names the open page in
// the Settings head instead, so this row stays hidden there and Back belongs to
// that head.
import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import IconButton from "@/shared/ui/IconButton";

export default function VaultPageHead(props: {
  title: string;
  onBack: () => void;
  /** Blocks Back while the page's write is pending. */
  backDisabled?: boolean;
  action?: JSX.Element;
}) {
  return (
    <header class="vault-page__head">
      <IconButton
        icon="chevron-left"
        label={t("settings.back")}
        class="vault-page__back"
        disabled={props.backDisabled}
        onClick={props.onBack}
      />
      <h2 class="vault-page__title">{props.title}</h2>
      <Show when={props.action}>
        {(action) => <div class="vault-page__action">{action()}</div>}
      </Show>
    </header>
  );
}
