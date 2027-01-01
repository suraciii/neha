import type { JSX } from "@solidjs/web";
import { type Accessor, createSignal, getOwner, onCleanup, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { createCopyFeedback } from "@/shared/lib/interaction";
import Banner from "@/shared/ui/Banner";
import "./CopyLinkFeedback.css";

export interface CopyLinkFeedbackController {
  /** Increments on each successful copy; 0 means no receipt is showing. */
  receipt: Accessor<number>;
  /** Whether the last copy failed and the persistent failure banner is showing. */
  failure: Accessor<boolean>;
  /** Writes the link and updates the receipt or failure banner. */
  copy: (link: string) => void;
  /** Retries the last failed link. */
  retry: () => void;
  /** Dismisses the failure banner explicitly. */
  dismissFailure: () => void;
  /** Clears the receipt and failure when the host changes its target. */
  clear: () => void;
}

// One active host across the whole app: a newer copy clears the previous
// host's receipt or failure so only one status region ever exists.
let activeHostClear: (() => void) | null = null;

function claimActiveHost(clearSelf: () => void): void {
  if (activeHostClear !== null && activeHostClear !== clearSelf) activeHostClear();
  activeHostClear = clearSelf;
}

function releaseActiveHost(clearSelf: () => void): void {
  if (activeHostClear === clearSelf) activeHostClear = null;
}

/**
 * Shared copy-link feedback state: a same-frame clipboard write that leaves a
 * persistent receipt or failure banner until the host clears it. The receipt
 * never auto-dismisses; a later success replaces it and a failure waits for an
 * explicit dismissal or a successful retry.
 */
export function createCopyLinkFeedback(): CopyLinkFeedbackController {
  const [receipt, setReceipt] = createSignal(0, { ownedWrite: true });
  const [failure, setFailure] = createSignal(false, { ownedWrite: true });
  let lastLink: string | null = null;
  const feedback = createCopyFeedback({ resetMs: 0, resetOnFail: false });
  const clearSelf = () => {
    lastLink = null;
    setReceipt(0);
    setFailure(false);
    feedback.reset();
  };
  const write = (link: string) => {
    claimActiveHost(clearSelf);
    lastLink = link;
    void feedback.copy(link).then((outcome) => {
      if (outcome === "copied") {
        setFailure(false);
        setReceipt((value) => value + 1);
      } else if (outcome === "failed") {
        setReceipt(0);
        setFailure(true);
      }
    });
  };
  if (getOwner() !== undefined) {
    onCleanup(() => {
      lastLink = null;
      releaseActiveHost(clearSelf);
    });
  }
  return {
    receipt,
    failure,
    copy: write,
    retry: () => {
      if (lastLink !== null) write(lastLink);
    },
    dismissFailure: () => {
      clearSelf();
      releaseActiveHost(clearSelf);
    },
    clear: () => {
      clearSelf();
      releaseActiveHost(clearSelf);
    },
  };
}

export interface CopyLinkFeedbackProps {
  controller: CopyLinkFeedbackController;
  /** Localized receipt text supplied by the Space-app host. */
  copiedLabel: string;
  class?: string;
}

/**
 * One active host's copy-link feedback: a centered single-line receipt below
 * the header (visual node hidden from assistive tech, one live status node)
 * and a persistent error Banner in the normal document flow.
 */
export default function CopyLinkFeedback(props: CopyLinkFeedbackProps): JSX.Element {
  return (
    <Show when={props.controller.receipt() > 0 || props.controller.failure()}>
      <div class={["copy-link-feedback", props.class ?? ""].filter(Boolean).join(" ")}>
        <Show keyed when={props.controller.receipt() > 0 ? props.controller.receipt() : null}>
          {(_receipt) => (
            <div class="copy-link-feedback__receipt" data-copy-link-receipt="true">
              <span
                class="copy-link-feedback__receipt-text"
                data-chat-receipt="true"
                aria-hidden="true"
              >
                {props.copiedLabel}
              </span>
              <span class="sr-only" role="status">
                {props.copiedLabel}
              </span>
            </div>
          )}
        </Show>
        <Show when={props.controller.failure()}>
          <Banner
            tone="error"
            role="alert"
            class="copy-link-feedback__banner"
            onDismiss={() => props.controller.dismissFailure()}
            onRetry={() => props.controller.retry()}
            retryLabel={t("common.retry")}
          >
            {t("common.copyFailed")}
          </Banner>
        </Show>
      </div>
    </Show>
  );
}
