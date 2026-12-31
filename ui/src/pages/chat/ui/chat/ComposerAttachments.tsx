import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import { FileLightbox, type FileLightboxImage } from "@/entities/file";
import { formatBytes } from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import { attachmentLabels } from "./attachmentLabels";
import { type ComposerController, isImageFile, type PendingAttachment } from "./useComposer";
import "./ComposerAttachments.css";

interface ComposerAttachmentsProps {
  composer: ComposerController;
  expandedId: string | null;
  onToggleName: (id: string | null) => void;
}

interface ChipLabel {
  name: string;
  version: string;
  extension: string;
}

function splitExtension(name: string): { stem: string; extension: string } {
  const dot = name.lastIndexOf(".");
  if (dot <= 0 || dot >= name.length - 1) return { stem: name, extension: "" };
  const extension = name.slice(dot + 1);
  if (!/^[a-z0-9]{1,10}$/i.test(extension)) return { stem: name, extension: "" };
  return { stem: name.slice(0, dot), extension };
}

function chipLabel(file: File, label: ReturnType<typeof attachmentLabels>[number]): ChipLabel {
  if (label.longName || label.version || label.extension) {
    const fallback = splitExtension(file.name);
    return {
      name: label.name || fallback.stem,
      version: label.version,
      extension: label.extension || fallback.extension,
    };
  }
  const split = splitExtension(file.name);
  return { name: split.stem, version: "", extension: split.extension };
}

function AttachmentTile(props: {
  attachment: PendingAttachment;
  label: ReturnType<typeof attachmentLabels>[number];
  previewable: boolean;
  locked: boolean;
  expanded: boolean;
  pointerReturn: boolean;
  onOpenDraft: (attachment: PendingAttachment, pointer: boolean, trigger: HTMLElement) => void;
  onToggleName: (id: string | null) => void;
  onRemove: (id: string) => void;
  onBroken: (id: string) => void;
  onTriggerBlur: (id: string) => void;
  onTriggerKey: (id: string) => void;
}) {
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
  const file = () => props.attachment.file;
  const size = () => formatBytes(file().size);
  const fullName = () => file().name;
  const tooltipText = () => `${fullName()} · ${size()}`;
  const tip = useTooltip({
    content: tooltipText,
    anchor,
    describe: () => false,
    keyboardFocusOnly: true,
  });
  const label = createMemo(() => chipLabel(file(), props.label));
  const isImage = () => props.previewable;
  const isBrokenImage = () => !props.previewable && isImageFile(file());

  return (
    <>
      <button
        ref={setAnchor}
        type="button"
        class={[
          "attachment__open",
          isImage() ? "attachment__open--image" : "attachment__open--file",
        ].join(" ")}
        disabled={props.locked}
        aria-label={
          isImage()
            ? `${t("chat.attachments.preview", { name: fullName() })} · ${size()}`
            : `${fullName()}, ${size()}`
        }
        aria-expanded={isImage() ? undefined : props.expanded ? "true" : "false"}
        data-pointer-return={props.pointerReturn ? "true" : undefined}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={tip.onPointerDown}
        onFocus={tip.onFocusIn}
        onBlur={() => {
          tip.onFocusOut();
          props.onTriggerBlur(props.attachment.id);
        }}
        onKeyDown={() => props.onTriggerKey(props.attachment.id)}
        onClick={(event) => {
          if (isImage()) {
            props.onOpenDraft(props.attachment, event.detail > 0, event.currentTarget);
          } else {
            props.onToggleName(props.expanded ? null : props.attachment.id);
          }
        }}
      >
        <Show
          when={isImage()}
          fallback={
            <>
              <span class="attachment__icon" aria-hidden="true">
                <Icon name={isBrokenImage() ? "image" : "file"} size="lg" />
              </span>
              <span class="attachment__text">
                <span class="attachment__heading" dir="auto" aria-hidden="true">
                  <span class="attachment__name">{label().name}</span>
                  <Show when={label().version}>
                    <span class="attachment__version">{label().version}</span>
                  </Show>
                </span>
                <span class="attachment__meta" dir="auto" aria-hidden="true">
                  <Show when={label().extension}>
                    <span class="attachment__extension">{label().extension}</span>
                    <span class="attachment__dot">·</span>
                  </Show>
                  <span class="attachment__size">{size()}</span>
                </span>
                <span class="sr-only">{fullName()}</span>
              </span>
            </>
          }
        >
          <img
            class="attachment__image"
            src={props.attachment.previewUrl ?? ""}
            alt=""
            draggable={false}
            decoding="async"
            onError={() => props.onBroken(props.attachment.id)}
          />
        </Show>
      </button>
      <TooltipPopover
        anchor={anchor()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={tooltipText()}
        onClose={tip.hide}
      />
      <Show when={!props.locked}>
        <button
          type="button"
          class="attachment__remove composer-attachment__remove"
          aria-label={t("chat.attachment.remove", { name: fullName() })}
          onClick={() => props.onRemove(props.attachment.id)}
        >
          <span class="composer-attachment__remove-mark" aria-hidden="true">
            <Icon name="x" size="xs" />
          </span>
        </button>
      </Show>
    </>
  );
}

export default function ComposerAttachments(props: ComposerAttachmentsProps) {
  let rail: HTMLUListElement | undefined;
  let wrap: HTMLDivElement | undefined;
  const [more, setMore] = createSignal(false);
  const [draftOpen, setDraftOpen] = createSignal(false);
  const [draftIndex, setDraftIndex] = createSignal(0);
  const [pointerReturnId, setPointerReturnId] = createSignal<string | null>(null);
  let openerId: string | null = null;

  const locked = () => props.composer.uploading();
  const items = (): PendingAttachment[] => {
    if (locked() && props.composer.uploadingAttachments().length > 0) {
      return props.composer.uploadingAttachments();
    }
    return props.composer.attachments();
  };
  const labels = createMemo(() =>
    attachmentLabels(items().map((attachment) => attachment.file.name)),
  );
  const broken = (id: string) => props.composer.brokenPreviewIds().has(id);
  const previewable = (attachment: PendingAttachment) =>
    attachment.previewUrl !== null && !broken(attachment.id);

  const draftImages = createMemo<FileLightboxImage[]>(() =>
    props.composer
      .attachments()
      .filter((attachment) => previewable(attachment) && attachment.previewUrl !== null)
      .map((attachment) => ({
        id: attachment.id,
        name: attachment.file.name,
        src: attachment.previewUrl ?? undefined,
      })),
  );

  const updateFade = () => {
    const element = rail;
    if (!element) return;
    setMore(element.scrollWidth - element.clientWidth - element.scrollLeft > 1);
  };

  createEffect(
    () => items().length > 0,
    (hasRail) => {
      const element = rail;
      if (!hasRail || !element) return;
      updateFade();
      queueMicrotask(updateFade);
      const onWheel = (event: WheelEvent) => {
        if (element.scrollWidth <= element.clientWidth) return;
        if (Math.abs(event.deltaY) <= Math.abs(event.deltaX)) return;
        event.preventDefault();
        element.scrollLeft += event.deltaY;
      };
      const onScroll = () => updateFade();
      element.addEventListener("wheel", onWheel, { passive: false });
      element.addEventListener("scroll", onScroll, { passive: true });
      let observer: ResizeObserver | undefined;
      if (typeof ResizeObserver === "function") {
        observer = new ResizeObserver(() => updateFade());
        observer.observe(element);
      }
      return () => {
        element.removeEventListener("wheel", onWheel);
        element.removeEventListener("scroll", onScroll);
        observer?.disconnect();
      };
    },
  );

  createEffect(
    () => items().length,
    () => {
      queueMicrotask(updateFade);
    },
  );

  createEffect(
    () => ({
      id: props.expandedId,
      uploading: props.composer.uploading(),
      attachments: props.composer.attachments(),
    }),
    ({ id, uploading, attachments }) => {
      if (id !== null && (uploading || !attachments.some((entry) => entry.id === id))) {
        props.onToggleName(null);
      }
    },
  );

  function openDraft(attachment: PendingAttachment, pointer: boolean, trigger: HTMLElement): void {
    if (locked()) return;
    const index = draftImages().findIndex((image) => image.id === attachment.id);
    if (index < 0) return;
    trigger.focus({ preventScroll: true });
    openerId = attachment.id;
    setPointerReturnId(pointer ? attachment.id : null);
    setDraftIndex(index);
    setDraftOpen(true);
  }

  function closeDraft(): void {
    setDraftOpen(false);
  }

  function restoreDraftFocus(index: number): HTMLElement | undefined {
    const opener = openerId
      ? rail?.querySelector<HTMLElement>(`[data-attachment-id="${openerId}"] .attachment__open`)
      : null;
    if (opener?.isConnected) return opener;
    const images = draftImages();
    const current = images[Math.min(Math.max(index, 0), images.length - 1)];
    if (current) {
      const tile = rail?.querySelector<HTMLElement>(
        `[data-attachment-id="${current.id}"] .attachment__open`,
      );
      if (tile?.isConnected) return tile;
    }
    return props.composer.inputElement() ?? undefined;
  }

  function removeDraftAt(index: number): void {
    if (locked()) return;
    const images = draftImages();
    const image = images[index];
    if (!image) return;
    const count = images.length;
    props.composer.removeAttachment(image.id);
    if (props.expandedId === image.id) props.onToggleName(null);
    const nextCount = count - 1;
    if (nextCount <= 0) {
      setDraftIndex(0);
      return;
    }
    const nextIndex = index >= count - 1 ? Math.max(0, index - 1) : index;
    setDraftIndex(nextIndex);
    queueMicrotask(() => {
      const remove = document.querySelector<HTMLElement>(".file-lightbox__action--draft");
      if (remove?.isConnected) remove.focus({ preventScroll: true });
    });
  }

  function removeAttachment(id: string): void {
    if (locked()) return;
    if (props.expandedId === id) props.onToggleName(null);
    if (pointerReturnId() === id) setPointerReturnId(null);
    props.composer.removeAttachment(id);
  }

  function onTriggerBlur(id: string): void {
    if (!draftOpen() && pointerReturnId() === id) setPointerReturnId(null);
  }

  function onTriggerKey(id: string): void {
    if (pointerReturnId() === id) setPointerReturnId(null);
  }

  const uploadInfo = () => (props.composer.uploading() ? props.composer.uploadProgress() : null);

  return (
    <>
      <Show when={items().length > 0}>
        <div ref={wrap} class="composer-attachments-wrap">
          <ul
            ref={rail}
            class={[
              "composer-attachments",
              locked() ? "composer-attachments--locked" : "",
              more() ? "composer-attachments--more" : "",
            ]
              .filter(Boolean)
              .join(" ")}
            aria-label={t("chat.attachments.label")}
          >
            <For each={items()}>
              {(attachment, index) => {
                const label = () =>
                  labels()[index()] ?? {
                    context: "",
                    name: attachment.file.name,
                    version: "",
                    extension: "",
                    longName: false,
                  };
                const canPreview = () => previewable(attachment);
                return (
                  <li
                    class={[
                      "attachment",
                      canPreview() ? "attachment--image" : "attachment--file",
                    ].join(" ")}
                    data-attachment-id={attachment.id}
                  >
                    <AttachmentTile
                      attachment={attachment}
                      label={label()}
                      previewable={canPreview()}
                      locked={locked()}
                      expanded={props.expandedId === attachment.id}
                      pointerReturn={pointerReturnId() === attachment.id}
                      onOpenDraft={openDraft}
                      onToggleName={props.onToggleName}
                      onRemove={removeAttachment}
                      onBroken={props.composer.markBrokenPreview}
                      onTriggerBlur={onTriggerBlur}
                      onTriggerKey={onTriggerKey}
                    />
                  </li>
                );
              }}
            </For>
          </ul>
          <Show when={uploadInfo()}>
            {(progress) => {
              const label = () =>
                t("chat.attachments.uploadingShort", {
                  current: progress().index,
                  total: progress().total,
                  percent: progress().percent,
                });
              return (
                <div
                  class="composer-attachments__meter"
                  role="progressbar"
                  aria-label={label()}
                  aria-valuemin={0}
                  aria-valuemax={100}
                  aria-valuenow={progress().percent}
                >
                  <span style={{ width: `${progress().percent}%` }} />
                </div>
              );
            }}
          </Show>
        </div>
      </Show>
      <Show when={draftOpen()}>
        <FileLightbox
          mode="draft"
          images={draftImages()}
          index={draftIndex()}
          onRemove={removeDraftAt}
          restoreFocus={(index) => restoreDraftFocus(index ?? draftIndex())}
          onClose={closeDraft}
        />
      </Show>
    </>
  );
}
