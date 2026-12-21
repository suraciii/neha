import CopyButton from "@/shared/ui/CopyButton";
import "./VerificationCode.css";

export interface VerificationCodeProps {
  /** The formatted code the reader compares against another screen. */
  code: string;
  /** Accessible name of the copy action while idle. */
  copyLabel: string;
  /** Accessible name of the copy action after a successful copy. */
  copiedLabel: string;
  /** Accessible name of the copy action after a failed copy. */
  failedLabel: string;
  /** `md` for dialogs (24px), `lg` for the approval page (28px). */
  size?: "md" | "lg";
  /** Announce value changes to assistive technology (the phone's waiting code). */
  live?: boolean;
  /** Layout hook for the surface that positions the code. */
  class?: string;
}

// One verification code: a large monospace group the reader compares against
// another screen, with the shared copy control beside it. Callers own the
// surrounding layout through `class`, so the same component sits centred on the
// approval page, in a connection dialog, and under the phone's connect title.
export default function VerificationCode(props: VerificationCodeProps) {
  let codeValue: HTMLElement | undefined;
  return (
    <div
      class={["verification-code", `verification-code--${props.size ?? "md"}`, props.class ?? ""]
        .filter(Boolean)
        .join(" ")}
    >
      <code
        ref={(element) => {
          codeValue = element;
        }}
        class="verification-code__value"
        // biome-ignore lint/a11y/noNoninteractiveTabindex: focusable verification code lets keyboard users select it and serves as the clipboard copy fallback.
        tabindex="0"
        aria-live={props.live ? "polite" : undefined}
      >
        {props.code}
      </code>
      <CopyButton
        class="verification-code__copy"
        value={props.code}
        label={props.copyLabel}
        copiedLabel={props.copiedLabel}
        failedLabel={props.failedLabel}
        fallbackElement={() => codeValue}
      />
    </div>
  );
}
