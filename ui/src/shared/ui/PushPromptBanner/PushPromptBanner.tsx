import { Show } from "solid-js";
import type { DevicePushSettingController } from "@/shared/lib/browser";
import Button from "@/shared/ui/Button";
import IconButton from "@/shared/ui/IconButton";

export interface PushPromptBannerProps {
  controller: DevicePushSettingController;
  title: string;
  hint: string;
  enableLabel: string;
  enablingLabel: string;
  dismissLabel: string;
  onDismiss: () => void;
  wide?: boolean;
}

// The one quiet push prompt shared by the PWA roster banner and the
// Automations page. It reuses the `.connect-hint` card anatomy, asks for the
// browser permission only when its primary button is pressed, and keeps a
// failure in a persistent inline alert instead of a toast.
export default function PushPromptBanner(props: PushPromptBannerProps) {
  return (
    <div class={props.wide ? "connect-hint connect-hint--wide" : "connect-hint"} role="status">
      <p class="connect-hint__text">{props.title}</p>
      <p class="connect-hint__hint">{props.hint}</p>
      <IconButton
        icon="x"
        size="xs"
        class="connect-hint__dismiss"
        label={props.dismissLabel}
        onClick={props.onDismiss}
      />
      <div class="connect-hint__actions">
        <Button
          variant="primary"
          size="sm"
          icon="bell"
          loading={props.controller.busy()}
          onClick={() => void props.controller.enable()}
        >
          {props.controller.busy() ? props.enablingLabel : props.enableLabel}
        </Button>
      </div>
      <Show when={props.controller.error()}>
        {(message) => (
          <p class="field__error" role="alert">
            {message()}
          </p>
        )}
      </Show>
    </div>
  );
}
