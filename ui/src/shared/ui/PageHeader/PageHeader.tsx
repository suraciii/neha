import type { JSX } from "@solidjs/web";
import { children, Show } from "solid-js";
import { t } from "@/shared/i18n";
import IconButton from "@/shared/ui/IconButton";
import "./PageHeader.css";

export interface PageHeaderProps {
  title?: string;
  titleId?: string;
  titleClass?: string;
  titleRef?: (element: HTMLHeadingElement) => void;
  titleTabIndex?: number;
  headingLevel?: 1 | 2;
  sub?: JSX.Element;
  // A compact control beside the heading, such as a Board's waiting requests.
  titleExtra?: JSX.Element;
  start?: JSX.Element;
  /** Wrap start + titles in .page__identity (used for the mobile floating pill). */
  identity?: boolean;
  measure?: "read" | "wide" | "full";
  variant?: "bar" | "inline" | "subpage";
  backLabel?: string;
  backDisabled?: boolean;
  backClass?: string;
  backRef?: (element: HTMLButtonElement) => void;
  backDataAttr?: `data-${string}`;
  onBack?: () => void;
  class?: string;
  actionClass?: string;
  actions?: JSX.Element;
  children?: JSX.Element;
}

// One management, details, or drawer head: an optional 32px Back square (40px
// square on a phone), a single-line title, and a non-shrinking action slot.
export default function PageHeader(props: PageHeaderProps) {
  const resolvedStart = children(() => props.start);
  const resolvedSub = children(() => props.sub);
  const resolvedTitleExtra = children(() => props.titleExtra);
  const resolvedActions = children(() => props.actions);
  const resolvedChildren = children(() => props.children);

  const hasStart = () => resolvedStart.toArray().length > 0;
  const hasSub = () => resolvedSub.toArray().length > 0;
  const hasTitleExtra = () => resolvedTitleExtra.toArray().length > 0;
  const hasActions = () => resolvedActions.toArray().length > 0;
  const hasChildren = () => resolvedChildren.toArray().length > 0;
  const hasTitles = () => props.title !== undefined || hasChildren();
  const hasIdentity = () => hasStart() || hasTitles();

  const renderHeading = () =>
    props.headingLevel === 2 || props.variant === "subpage" ? (
      <h2
        id={props.titleId}
        class={props.titleClass}
        ref={(element) => props.titleRef?.(element)}
        tabindex={props.titleTabIndex}
      >
        {props.title}
      </h2>
    ) : (
      <h1
        id={props.titleId}
        class={props.titleClass}
        ref={(element) => props.titleRef?.(element)}
        tabindex={props.titleTabIndex}
      >
        {props.title}
      </h1>
    );

  const renderTitles = () => (
    <Show when={hasTitles()}>
      <div class="page__titles">
        <Show
          when={hasTitleExtra()}
          fallback={<Show when={props.title !== undefined}>{renderHeading()}</Show>}
        >
          <div class="page__title-row">
            <Show when={props.title !== undefined}>{renderHeading()}</Show>
            {resolvedTitleExtra()}
          </div>
        </Show>
        <Show when={hasSub()}>
          <div class="page__sub">{resolvedSub()}</div>
        </Show>
        {resolvedChildren()}
      </div>
    </Show>
  );

  const backData = () =>
    props.backDataAttr ? { [props.backDataAttr]: "" } : ({} as Record<string, string>);

  return (
    <header
      class={[
        "page__head",
        props.variant === "inline" || props.variant === "subpage" ? "page__head--inline" : "",
        props.variant === "subpage" ? "page__head--subpage subpage-head" : "",
        props.class ?? "",
      ]
        .filter(Boolean)
        .join(" ")}
    >
      <div
        class={[
          "page__head-inner",
          props.measure === "wide"
            ? "page__head-inner--wide"
            : props.measure === "full" || props.variant === "subpage"
              ? "page__head-inner--full"
              : "",
        ]
          .filter(Boolean)
          .join(" ")}
      >
        <Show when={props.onBack}>
          {(goBack) => (
            <IconButton
              {...backData()}
              icon="chevron-left"
              label={props.backLabel || t("common.back")}
              disabled={props.backDisabled}
              class={["page__back", props.backClass ?? ""].filter(Boolean).join(" ")}
              shape="square"
              ref={(element) => props.backRef?.(element)}
              onClick={() => goBack()()}
            />
          )}
        </Show>
        <Show
          when={props.identity}
          fallback={
            <>
              {resolvedStart()}
              {renderTitles()}
            </>
          }
        >
          <Show when={hasIdentity()}>
            <div class="page__identity">
              {resolvedStart()}
              {renderTitles()}
            </div>
          </Show>
        </Show>
        <Show when={hasActions()}>
          <div class={["page__actions", props.actionClass ?? ""].filter(Boolean).join(" ")}>
            {resolvedActions()}
          </div>
        </Show>
      </div>
    </header>
  );
}
