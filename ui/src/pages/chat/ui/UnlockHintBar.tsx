// The quiet single-line bar above the composer after a locked Windows Computer
// becomes available again. It offers one action, Continue; it never replays a
// refused desktop action on its own.
import { type Accessor, createEffect, createMemo, createSignal, onCleanup, Show } from "solid-js";
import type { Computer, Message } from "@/shared/api";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import { UNLOCK_HINT_WINDOW_MS, unlockHintFor } from "../model/unlockHint";
import "./UnlockHintBar.css";

interface UnlockHintBarProps {
  messages: Accessor<Message[]>;
  computers: Accessor<Computer[] | undefined>;
  refusals?: Accessor<Readonly<Record<string, string>> | undefined>;
  submitting: Accessor<boolean>;
  onContinue: (text: string) => void;
}

export default function UnlockHintBar(props: UnlockHintBarProps) {
  // A timer at the window's end recomputes the memo with a fresh clock, so a
  // hint whose Bot reply ages out disappears without waiting for another read.
  const [tick, setTick] = createSignal(0);
  const hint = createMemo(() => {
    tick();
    return unlockHintFor({
      messages: props.messages(),
      computers: props.computers(),
      refusals: props.refusals?.(),
      now: Date.now(),
    });
  });

  let expiryTimer: ReturnType<typeof setTimeout> | undefined;
  createEffect(
    () => {
      if (!hint()) return null;
      const at = Date.parse(props.messages().at(-1)?.at ?? "");
      if (!Number.isFinite(at)) return null;
      const remaining = at + UNLOCK_HINT_WINDOW_MS - Date.now();
      return remaining > 0 ? remaining : null;
    },
    (remaining) => {
      clearTimeout(expiryTimer);
      expiryTimer = undefined;
      if (remaining === null) return;
      expiryTimer = setTimeout(() => setTick((value) => value + 1), remaining + 10);
    },
  );
  onCleanup(() => clearTimeout(expiryTimer));

  return (
    <Show when={hint()}>
      {(value) => (
        <div class="chat__unlock-hint">
          <span class="chat__unlock-hint-text" role="status">
            {t("chat.unlockHint.unlocked", { computer: value().computer })}
          </span>
          <Button
            variant="link"
            size="sm"
            disabled={props.submitting()}
            onClick={() => props.onContinue(t("chat.unlockHint.continue"))}
          >
            {t("chat.unlockHint.continue")}
          </Button>
        </div>
      )}
    </Show>
  );
}
