import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import "./CreditSupportLink.css";

/** The one optional Operator contact link for requesting more credit. */
export default function CreditSupportLink(props: {
  href?: string | null;
  label?: string;
  class?: string;
}) {
  return (
    <Show when={props.href}>
      {(href) => (
        <Button
          variant="link"
          size="sm"
          class={props.class ? `credit-support-link ${props.class}` : "credit-support-link"}
          href={href()}
          target={href().startsWith("https://") ? "_blank" : undefined}
          rel={href().startsWith("https://") ? "noopener noreferrer" : undefined}
        >
          {props.label ?? t("credit.requestMore")}
        </Button>
      )}
    </Show>
  );
}
