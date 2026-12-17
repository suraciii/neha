import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";

import IconButton from "@/shared/ui/IconButton";
import "./SubpageHeader.css";

export interface SubpageHeaderProps {
  /** Names the open page in the head. */
  title: string;
  /** When set, the head starts with a Back control that runs this action. */
  onBack?: () => void;
  /** Blocks Back while a write is pending, like the old dialog's close guard. */
  backDisabled?: boolean;
  /** Accessible name of Back; says where it returns, not only "Back". */
  backLabel?: string;
  /** The one action control the head carries at its trailing edge. */
  action?: JSX.Element;
  /** Wrapper classes for the head row. */
  class?: string;
  /** Extra classes for the Back control. */
  backClass?: string;
  /** Extra classes for the title. */
  titleClass?: string;
  /** Extra classes for the trailing action slot. */
  actionClass?: string;
  titleId?: string;
}

// The one subpage head: Back on the start edge, the page title in the middle,
// and at most one trailing action. It is declarative on purpose: the page
// passes what the head says and does, and the surface around it paints the
// control instead of reach-in portals.
export default function SubpageHeader(props: SubpageHeaderProps) {
  const classes = () => ["subpage-head", props.class ?? ""].filter(Boolean).join(" ");
  const backClasses = () =>
    ["page__back", "subpage-head__back", props.backClass ?? ""].filter(Boolean).join(" ");
  const titleClasses = () =>
    ["subpage-head__title", props.titleClass ?? ""].filter(Boolean).join(" ");
  const actionClasses = () =>
    ["subpage-head__action", props.actionClass ?? ""].filter(Boolean).join(" ");

  return (
    <header class={classes()}>
      <Show when={props.onBack}>
        <IconButton
          icon="chevron-left"
          label={props.backLabel ?? "Back"}
          disabled={props.backDisabled}
          class={backClasses()}
          onClick={() => props.onBack?.()}
        />
      </Show>
      <h2 class={titleClasses()} id={props.titleId}>
        {props.title}
      </h2>
      <Show when={props.action}>{(action) => <div class={actionClasses()}>{action()}</div>}</Show>
    </header>
  );
}
