import type { JSX } from "@solidjs/web";
import IconButton from "@/shared/ui/IconButton";

// One management, details, or drawer head: a 32px Back square (44px circle on
// a phone), a single-line title, and a non-shrinking action slot. The 56px
// height is the page head's own step.
export default function PageHeader(props: {
  title: string;
  sub?: string;
  measure?: "read" | "wide";
  backLabel: string;
  onBack: () => void;
  class?: string;
  actions?: JSX.Element;
  children?: JSX.Element;
}) {
  return (
    <header class={["page__head", props.class ?? ""].filter(Boolean).join(" ")}>
      <div
        class={["page__head-inner", props.measure === "wide" ? "page__head-inner--wide" : ""]
          .filter(Boolean)
          .join(" ")}
      >
        <IconButton
          icon="chevron-left"
          label={props.backLabel}
          class="page__back"
          shape="square"
          onClick={props.onBack}
        />
        <div class="page__titles">
          <h1>{props.title}</h1>
          {props.sub ? <span class="page__sub">{props.sub}</span> : null}
          {props.children}
        </div>
        {props.actions ? <div class="page__actions">{props.actions}</div> : null}
      </div>
    </header>
  );
}
