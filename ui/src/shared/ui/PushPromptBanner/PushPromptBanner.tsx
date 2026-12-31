import { createEffect, createSignal, Show } from "solid-js";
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
  // Called when this banner's own enable button is pressed, before the shared
  // controller starts, so the surface knows this prompt owns the attempt.
  onEnableAttempt?: () => void;
  wide?: boolean;
}

// Tracks whether a prompt surface started the current enable attempt. Only
// that surface may keep its banner visible after the browser permission
// leaves "default" (for example permission granted but subscribing failed):
// busy or an error from another surface such as Settings must not raise the
// prompt for a device that already decided.
export function createPushPromptAttempt(controller: () => DevicePushSettingController | undefined) {
  const [attempted, setAttempted] = createSignal(false);
  createEffect(
    () => {
      const current = controller();
      return current === undefined
        ? null
        : {
            state: current.state(),
            busy: current.busy(),
            error: current.error(),
            permission: current.permission(),
          };
    },
    (current) => {
      if (
        current === null ||
        current.state !== "off" ||
        (!current.busy && current.error === null && current.permission === "default")
      ) {
        setAttempted(false);
      }
    },
  );
  return {
    attempted,
    begin: () => setAttempted(true),
    reset: () => setAttempted(false),
  };
}

// The prompt is for a device whose browser permission is still undecided. A
// banner's own attempt also keeps it on screen while that attempt is busy or
// has failed after the permission changed.
export function pushPromptPermissionAllows(
  controller: DevicePushSettingController,
  attempted: boolean,
): boolean {
  return (
    controller.permission() === "default" ||
    (attempted && (controller.error() !== null || controller.busy()))
  );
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
          onClick={() => {
            props.onEnableAttempt?.();
            void props.controller.enable();
          }}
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
