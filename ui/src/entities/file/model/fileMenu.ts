// The one menu a File or Page row offers wherever it appears: the shared File
// card, the Bot Library rows, and the Board Library rows. A right-click is only
// an accelerator over the visible controls, so every handler, permission, and
// busy state comes from the surface that already owns the control; this module
// only decides which actions the menu holds and in what order.
import { spaceEndpoints } from "@/generated/endpoints";
import { spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import type { IconName } from "@/shared/ui/Icon";
import { isSafeRasterImage } from "./fileMedia";

export type FileMenuActionId =
  "preview" | "open" | "save" | "download" | "locate" | "pin" | "remove" | "export";

export interface FileMenuAction {
  id: FileMenuActionId;
  label: string;
  ariaLabel?: string;
  icon: IconName;
  danger?: boolean;
  disabled?: boolean;
  // Destructive actions sit last, set apart from the quiet actions above.
  separatorBefore?: boolean;
  onSelect: () => void;
}

export interface FileMenuPreview {
  kind: "image" | "pdf" | "document";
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
  locate?: { label: string; ariaLabel?: string; onSelect: () => void } | null;
  pin?: { label: string; ariaLabel?: string; disabled?: boolean; onToggle: () => void } | null;
  remove?: { label: string; ariaLabel?: string; disabled?: boolean; onSelect: () => void } | null;
}

// The File actions in menu order: Preview, Open and Save as (desktop) or
// Download (browser), Locate, Pin/Unpin, and the destructive Remove last.
export function fileMenuActions(options: FileMenuOptions): FileMenuAction[] {
  const actions: FileMenuAction[] = [];
  if (options.preview) {
    actions.push({
      id: "preview",
      label: t("chat.file.previewShort"),
      ariaLabel: t(previewLabelKey(options.preview.kind), { name: options.name }),
      icon: "eye",
      onSelect: options.preview.onSelect,
    });
  }
  if (options.desktop) {
    if (options.open) {
      actions.push({
        id: "open",
        label: t("file.open"),
        ariaLabel: t("file.openNamed", { name: options.name }),
        icon: "external",
        disabled: options.busy,
        onSelect: options.open,
      });
    }
    if (options.save) {
      actions.push({
        id: "save",
        label: t("file.saveAs"),
        ariaLabel: t("file.saveAsNamed", { name: options.name }),
        icon: "download",
        disabled: options.busy,
        onSelect: options.save,
      });
    }
  } else if (options.download) {
    actions.push({
      id: "download",
      label: t("chat.file.downloadShort"),
      ariaLabel: t("chat.file.download", { name: options.name }),
      icon: "download",
      onSelect: options.download,
    });
  }
  if (options.locate) {
    actions.push({
      id: "locate",
      label: options.locate.label,
      ariaLabel: options.locate.ariaLabel,
      icon: "message",
      onSelect: options.locate.onSelect,
    });
  }
  if (options.pin) {
    actions.push({
      id: "pin",
      label: options.pin.label,
      ariaLabel: options.pin.ariaLabel,
      icon: "pin",
      disabled: options.pin.disabled,
      onSelect: options.pin.onToggle,
    });
  }
  if (options.remove) {
    actions.push({
      id: "remove",
      label: options.remove.label,
      ariaLabel: options.remove.ariaLabel,
      icon: "trash",
      danger: true,
      separatorBefore: true,
      disabled: options.remove.disabled,
      onSelect: options.remove.onSelect,
    });
  }
  return actions;
}

// The accessible name of a row's preview control: each reader kind names what
// it opens.
export function previewLabelKey(
  kind: FileMenuPreview["kind"],
): "chat.file.view" | "chat.file.viewPdf" | "chat.file.viewDocument" {
  switch (kind) {
    case "pdf":
      return "chat.file.viewPdf";
    case "document":
      return "chat.file.viewDocument";
  }
  return "chat.file.view";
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

const NATIVE_IMAGE_TARGET =
  "img, .file-card__preview, .file-card-row__preview, [data-native-image-menu]";

// Whether a pointer or keyboard target sits on the browser's rendered image
// itself rather than on a surrounding row's filename or text controls.
export function targetKeepsNativeImageMenu(
  target: EventTarget | null,
  mediaType: string | null | undefined,
  desktop: boolean,
): boolean {
  if (!fileKeepsNativeMenu(mediaType, desktop)) return false;
  const element =
    target instanceof Element ? target : target instanceof Node ? target.parentElement : null;
  return element !== null && element.closest(NATIVE_IMAGE_TARGET) !== null;
}

// A custom menu replaces the native one only when it has at least two
// meaningful actions and, when called for a whole-image card, the browser's
// image menu is not in charge.
export function fileMenuAvailable(input: {
  mediaType: string | null | undefined;
  desktop: boolean;
  actionCount: number;
  imageSurfaceOnly?: boolean;
}): boolean {
  if (input.actionCount < 2) return false;
  return input.imageSurfaceOnly === true
    ? !fileKeepsNativeMenu(input.mediaType, input.desktop)
    : true;
}

// Hands the browser the File's own download route, the same URL the visible
// download control names. The link lives only for the click.
export function downloadFileInBrowser(fileId: string, name: string): void {
  const link = document.createElement("a");
  link.href = spaceEndpoints.filesById(fileId);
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
