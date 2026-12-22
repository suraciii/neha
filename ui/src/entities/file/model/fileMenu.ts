// The one menu a File or Page row offers wherever it appears: the shared File
// card, the Bot Library rows, and the Board Library rows. A right-click is only
// an accelerator over the visible controls, so every handler, permission, and
// busy state comes from the surface that already owns the control; this module
// only decides which actions the menu holds and in what order.
import { spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import type { IconName } from "@/shared/ui/Icon";
import { isSafeRasterImage } from "./fileMedia";

export type FileMenuActionId =
  "preview" | "open" | "save" | "download" | "locate" | "pin" | "remove" | "export";

export interface FileMenuAction {
  id: FileMenuActionId;
  label: string;
  icon: IconName;
  danger?: boolean;
  disabled?: boolean;
  // Destructive actions sit last, set apart from the quiet actions above.
  separatorBefore?: boolean;
  onSelect: () => void;
}

export interface FileMenuPreview {
  kind: "image" | "pdf";
  onSelect: () => void;
}

export interface FileMenuOptions {
  name: string;
  // Whether this window's desktop shell opens and saves Space files itself; a
  // browser keeps its download action instead.
  desktop: boolean;
  busy?: boolean;
  preview?: FileMenuPreview | null;
  open?: (() => void) | null;
  save?: (() => void) | null;
  download?: (() => void) | null;
  locate?: { label: string; onSelect: () => void } | null;
  pin?: { label: string; disabled?: boolean; onToggle: () => void } | null;
  remove?: { label: string; disabled?: boolean; onSelect: () => void } | null;
}

// The File actions in menu order: Preview, Open and Save as (desktop) or
// Download (browser), Locate, Pin/Unpin, and the destructive Remove last.
export function fileMenuActions(options: FileMenuOptions): FileMenuAction[] {
  const actions: FileMenuAction[] = [];
  if (options.preview) {
    actions.push({
      id: "preview",
      label: t(options.preview.kind === "pdf" ? "chat.file.viewPdf" : "chat.file.view", {
        name: options.name,
      }),
      icon: "eye",
      onSelect: options.preview.onSelect,
    });
  }
  if (options.desktop) {
    if (options.open) {
      actions.push({
        id: "open",
        label: t("file.open"),
        icon: "external",
        disabled: options.busy,
        onSelect: options.open,
      });
    }
    if (options.save) {
      actions.push({
        id: "save",
        label: t("file.saveAs"),
        icon: "download",
        disabled: options.busy,
        onSelect: options.save,
      });
    }
  } else if (options.download) {
    actions.push({
      id: "download",
      label: t("chat.file.downloadShort"),
      icon: "download",
      onSelect: options.download,
    });
  }
  if (options.locate) {
    actions.push({
      id: "locate",
      label: options.locate.label,
      icon: "message",
      onSelect: options.locate.onSelect,
    });
  }
  if (options.pin) {
    actions.push({
      id: "pin",
      label: options.pin.label,
      icon: "pin",
      disabled: options.pin.disabled,
      onSelect: options.pin.onToggle,
    });
  }
  if (options.remove) {
    actions.push({
      id: "remove",
      label: options.remove.label,
      icon: "trash",
      danger: true,
      separatorBefore: true,
      disabled: options.remove.disabled,
      onSelect: options.remove.onSelect,
    });
  }
  return actions;
}

// Whether this window's desktop shell opens and saves Space files itself. A
// browser has no shell, so it keeps its plain download links and its native
// menu on safe raster images.
export function desktopFiles(): boolean {
  const bridge = spacePageBridge();
  return (
    typeof bridge?.openSpaceFile === "function" && typeof bridge?.saveSpaceFileAs === "function"
  );
}

// A browser keeps its own menu on a safe raster image so the reader can copy
// the picture or save it directly; the client's menu never replaces it.
export function fileKeepsNativeMenu(
  mediaType: string | null | undefined,
  desktop: boolean,
): boolean {
  return !desktop && isSafeRasterImage(mediaType);
}

// A custom menu replaces the native one only when the browser's image menu is
// not in charge and the File still has at least two meaningful actions.
export function fileMenuAvailable(input: {
  mediaType: string | null | undefined;
  desktop: boolean;
  actionCount: number;
}): boolean {
  return !fileKeepsNativeMenu(input.mediaType, input.desktop) && input.actionCount >= 2;
}

// Hands the browser the File's own download route, the same URL the visible
// download control names. The link lives only for the click.
export function downloadFileInBrowser(fileId: string, name: string): void {
  const link = document.createElement("a");
  link.href = `/api/files/${encodeURIComponent(fileId)}`;
  link.download = name;
  link.hidden = true;
  document.body.append(link);
  link.click();
  link.remove();
}

const FOCUSABLE = 'button:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])';

// The stable control a row or card menu anchors to: the focusable control the
// pointer touched (or the keyboard sat on), otherwise the card's primary
// control. Keeping it focusable lets MenuPanel restore focus after Escape and
// keep a Modal's data-focus-owner.
export function contextMenuAnchor(root: HTMLElement, target?: EventTarget | null): HTMLElement {
  const fromTarget = target instanceof Element ? target.closest<HTMLElement>(FOCUSABLE) : null;
  if (fromTarget !== null && root.contains(fromTarget)) return fromTarget;
  if (root.matches(FOCUSABLE)) return root;
  const active = document.activeElement;
  if (active instanceof HTMLElement && root.contains(active) && active.matches(FOCUSABLE)) {
    return active;
  }
  return root.querySelector<HTMLElement>(FOCUSABLE) ?? root;
}
