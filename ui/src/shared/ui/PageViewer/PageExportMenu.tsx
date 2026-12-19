// The Page's export popover: every reader can save the HTML or print it, while
// only its owner can change who may read it or offer a public link. The popover
// is not a modal: it never covers the Page, Escape or a press elsewhere
// dismisses it, the keyboard may Tab out of it, and focus returns to the
// control that opened it. A one-person Local Deployment offers the exports
// alone, under the name Export.

import { createEffect, createSignal, createUniqueId, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { moveFocusFrom } from "@/shared/lib/interaction";
import Button from "@/shared/ui/Button";
import type { IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import Popover from "@/shared/ui/Popover";
import PageLinkSection from "./PageLinkSection";
import type { PagePublicLink } from "./publicLink";

export interface PageExportMenuProps {
  // The trigger's words, and the popover's name for a reader.
  label: string;
  icon: IconName;
  // Ownership, not a Deployment's shape, gates the sharing controls. A
  // one-person Local Deployment additionally has nobody to share with.
  owner: boolean;
  canShare: boolean;
  // Whether the Space serves public Pages, so the owner may offer a public
  // link at all.
  publicPagesEnabled: boolean;
  // Who may read the Page now, in the reader's words.
  accessLabel: string;
  link: PagePublicLink | null;
  // A download is on its way.
  downloading: boolean;
  // A write to the public link is on its way.
  linkBusy: boolean;
  // The last public link write's failure, in the reader's words.
  linkError: string | null;
  onDownload: () => void;
  onPrint: () => void;
  onShare: () => void;
  onEnableLink: () => void;
  onRevokeLink: () => Promise<void>;
}

export default function PageExportMenu(props: PageExportMenuProps) {
  const [open, setOpen] = createSignal(false);
  const id = createUniqueId();
  let trigger: HTMLButtonElement | undefined;
  let download: HTMLButtonElement | undefined;
  // The keyboard work a close defers until the panel is gone: walking on from
  // the trigger when Tab leaves the popover.
  let afterClose: (() => void) | null = null;

  function close(restore: boolean) {
    if (!open()) return;
    setOpen(false);
    if (restore && trigger?.isConnected) trigger.focus({ preventScroll: true });
  }

  // Opening lands on the first action, as every menu in the client does. The
  // panel mounts in a portal after this frame, so the focus waits for it.
  createEffect(
    () => open(),
    (isOpen) => {
      if (isOpen) {
        queueMicrotask(() => download?.focus());
        return;
      }
      const run = afterClose;
      afterClose = null;
      run?.();
    },
  );

  function onKeyDown(event: KeyboardEvent): void {
    if (event.key !== "Tab") return;
    // The panel is portaled to the end of the body, so the browser's own Tab
    // would leave the trigger's neighbourhood. Close first, then walk the
    // document's own stop list on from the trigger once the panel is gone.
    event.preventDefault();
    const backwards = event.shiftKey;
    const from = trigger;
    afterClose = () => {
      if (from?.isConnected) moveFocusFrom(from, backwards);
    };
    close(false);
  }

  return (
    <>
      <Button
        ref={(element) => {
          trigger = element;
        }}
        variant="ghost"
        size="sm"
        icon={props.icon}
        class="page-viewer__action"
        ariaLabel={props.label}
        ariaHasPopup="dialog"
        ariaExpanded={open()}
        ariaControls={open() ? id : undefined}
        onClick={() => (open() ? close(true) : setOpen(true))}
      >
        <span class="page-viewer__action-label">{props.label}</span>
      </Button>
      <Popover
        anchor={trigger}
        open={open()}
        onClose={(reason) => close(reason === "escape")}
        align="end"
        minWidth={280}
        maxWidth={340}
        role="dialog"
        label={props.label}
        id={id}
        class="page-export"
        onKeyDown={onKeyDown}
      >
        <div class="page-export__head">
          <h2 class="page-export__title">{props.label}</h2>
          <IconButton icon="x" label={t("common.close")} onClick={() => close(true)} />
        </div>
        <div class="page-export__body">
          <section class="page-export__group" aria-labelledby={`${id}-export`}>
            <h3 class="page-export__label" id={`${id}-export`}>
              {t("page.export")}
            </h3>
            <Button
              ref={(element) => {
                download = element;
              }}
              variant="quiet"
              size="sm"
              icon="download"
              class="page-export__action"
              loading={props.downloading}
              onClick={() => {
                close(true);
                props.onDownload();
              }}
            >
              {t("page.export.download")}
            </Button>
            <Button
              variant="quiet"
              size="sm"
              icon="file"
              class="page-export__action"
              onClick={() => {
                close(true);
                props.onPrint();
              }}
            >
              {t("page.export.print")}
            </Button>
          </section>
          <Show when={props.owner && props.canShare}>
            <section class="page-export__group" aria-labelledby={`${id}-share`}>
              <h3 class="page-export__label" id={`${id}-share`}>
                {t("page.share.title")}
              </h3>
              <p class="page-export__hint">{props.accessLabel}</p>
              <Button
                variant="quiet"
                size="sm"
                icon="users"
                class="page-export__action"
                onClick={() => {
                  close(true);
                  props.onShare();
                }}
              >
                {t("page.share.change")}
              </Button>
            </section>
          </Show>
          <Show when={props.owner && props.canShare && props.publicPagesEnabled}>
            <PageLinkSection
              link={props.link}
              busy={props.linkBusy}
              error={props.linkError}
              onEnable={props.onEnableLink}
              onRevoke={props.onRevokeLink}
            />
          </Show>
        </div>
      </Popover>
    </>
  );
}
