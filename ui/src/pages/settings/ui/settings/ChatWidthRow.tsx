import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  onCleanup,
  Show,
  untrack,
} from "solid-js";
import { t } from "@/shared/i18n";
import {
  cancelDmReadWidthPreview,
  commitDmReadWidth,
  createMediaQuery,
  DM_FINE_POINTER_QUERY,
  DM_READ_WIDTH_KEY_LARGE_STEP,
  DM_READ_WIDTH_MAX,
  DM_READ_WIDTH_MIN,
  DM_READ_WIDTH_REGULAR,
  type DmReadWidthCommitResult,
  dmReadWidthLayout,
  dmReadWidthLayoutActive,
  dmReadWidthPreference,
  dmReadWidthPreview,
  dmReadWidthRevision,
  dmWidthBounds,
  dmWidthHandlesAvailable,
  NARROW_QUERY,
  openShortcutLayer,
  previewDmReadWidth,
  resolveDmReadWidth,
} from "@/shared/lib/interaction";
import Button from "@/shared/ui/Button";
import Disclosure from "@/shared/ui/Disclosure";
import { Input } from "@/shared/ui/Field";
import IconButton from "@/shared/ui/IconButton";

function parseDraft(raw: string, upper: number): number | null {
  const trimmed = raw.trim();
  if (!/^\d+$/.test(trimmed)) return null;
  const value = Number(trimmed);
  return Number.isInteger(value) && value >= DM_READ_WIDTH_MIN && value <= upper ? value : null;
}

// The Preferences row for the private-chat reading width. Collapsed it shows
// only the label and the current value ("Auto" or "900 px"); opening it exposes
// the step keys, integer field, Restore default, Cancel, and Done. Drafts
// preview live in the chat behind the dialog and only commit on Done or Restore
// default, so Cancel, Escape, closing Settings, or an external storage change
// rolls the preview back.
export default function ChatWidthRow(props: { shown?: boolean }) {
  const narrow = createMediaQuery(NARROW_QUERY);
  const finePointer = createMediaQuery(DM_FINE_POINTER_QUERY);
  const layout = dmReadWidthLayout;
  const pref = dmReadWidthPreference;
  const preview = dmReadWidthPreview;
  const revision = dmReadWidthRevision;
  const bounds = createMemo(() => dmWidthBounds(layout().paneWidth, layout().flowWidth));
  const visible = () => props.shown !== false;
  const measured = dmReadWidthLayoutActive;
  const max = () => (measured() ? bounds().max : DM_READ_WIDTH_MAX);
  const adjustable = () => (measured() ? max() > DM_READ_WIDTH_MIN : true);
  const displayWidth = () =>
    measured()
      ? resolveDmReadWidth(bounds(), preview() ?? pref())
      : (pref() ?? DM_READ_WIDTH_REGULAR);
  const storedWidth = () =>
    measured() && pref() !== null ? resolveDmReadWidth(bounds(), pref()) : pref();
  const limited = () => measured() && pref() !== null && storedWidth() !== pref();
  const handlesAvailable = () =>
    measured() && dmWidthHandlesAvailable(bounds(), narrow(), finePointer());
  const summaryValue = () =>
    pref() === null ? t("settings.preferences.chatWidthAuto") : `${pref()} px`;

  const [open, setOpen] = createSignal(false);
  const [draft, setDraft] = createSignal("");
  const [announcement, setAnnouncement] = createSignal("");
  const idBase = createUniqueId();
  const inputId = `${idBase}-width`;
  const rangeId = `${idBase}-range`;
  const scopeId = `${idBase}-scope`;
  const helpId = `${idBase}-help`;
  const errorId = `${idBase}-error`;
  let rootEl: HTMLDivElement | undefined;
  let inputEl: HTMLInputElement | undefined;
  let initialDisplay = DM_READ_WIDTH_MIN;

  const draftValue = () => parseDraft(draft(), max());
  const draftInvalid = () => open() && adjustable() && draftValue() === null;
  const rangeText = () =>
    !measured()
      ? t("settings.preferences.chatWidthRange", { max: DM_READ_WIDTH_MAX })
      : adjustable()
        ? t("settings.preferences.chatWidthRange", { max: max() })
        : t("settings.preferences.chatWidthWiden");
  const scopeText = () =>
    !measured()
      ? t("settings.preferences.chatWidthNoPreview")
      : limited()
        ? t("settings.preferences.chatWidthLimited", {
            saved: pref() ?? "",
            shown: storedWidth() ?? displayWidth(),
          })
        : t("settings.preferences.chatWidthScope", { width: bounds().automatic });
  const helpText = () =>
    handlesAvailable()
      ? t("settings.preferences.chatWidthHelp")
      : t("settings.preferences.chatWidthHelpNarrow");
  const describedBy = () =>
    [scopeId, rangeId, draftInvalid() ? errorId : undefined, helpId].filter(Boolean).join(" ");

  function announceResult(result: DmReadWidthCommitResult): void {
    if (result.announcement === "notSaved") {
      setAnnouncement(t("chat.width.notSaved"));
    } else if (result.announcement === "restored") {
      setAnnouncement(t("chat.width.restored"));
    }
  }

  function focusSummary(): void {
    queueMicrotask(() => {
      const summary = rootEl?.querySelector<HTMLElement>("summary");
      if (summary?.isConnected) summary.focus({ preventScroll: true });
    });
  }

  function clearDraft(): void {
    cancelDmReadWidthPreview();
    setDraft("");
  }

  function collapse(focusRow: boolean): void {
    clearDraft();
    setOpen(false);
    if (focusRow) focusSummary();
  }

  function openRow(): void {
    if (narrow() || !visible()) return;
    initialDisplay = displayWidth();
    setDraft(String(initialDisplay));
    setAnnouncement("");
    setOpen(true);
    queueMicrotask(() => {
      if (!open()) return;
      if (inputEl && !inputEl.disabled) {
        inputEl.focus({ preventScroll: true });
        inputEl.select?.();
      }
    });
  }

  function handleToggle(next: boolean): void {
    if (next) openRow();
    else collapse(false);
  }

  function onDraftInput(raw: string): void {
    setDraft(raw);
    if (!measured() || !adjustable()) return;
    const value = parseDraft(raw, max());
    if (value !== null) previewDmReadWidth(value);
  }

  function step(delta: number): void {
    if (!adjustable()) return;
    const base = draftValue() ?? displayWidth();
    const next = Math.min(max(), Math.max(DM_READ_WIDTH_MIN, base + delta));
    setDraft(String(next));
    if (measured()) previewDmReadWidth(next);
    else cancelDmReadWidthPreview();
  }

  function stepDisabled(delta: number): boolean {
    if (!adjustable()) return true;
    const current = draftValue();
    if (current === null) return false;
    return delta < 0 ? current <= DM_READ_WIDTH_MIN : current >= max();
  }

  function submit(event: SubmitEvent): void {
    event.preventDefault();
    if (!adjustable()) {
      collapse(true);
      return;
    }
    const value = draftValue();
    if (value === null) return;
    if (value !== initialDisplay) {
      const result = commitDmReadWidth(value);
      announceResult(result);
    } else {
      clearDraft();
    }
    collapse(true);
  }

  function cancel(): void {
    collapse(true);
  }

  function restoreDefault(): void {
    if (pref() === null) return;
    const result = commitDmReadWidth(null);
    collapse(true);
    announceResult(result);
  }

  createEffect(
    () => open(),
    (isOpen) => {
      if (!isOpen) return;
      // Escape unwinds the open editor before it reaches the Settings dialog.
      return openShortcutLayer({
        id: "chat-width",
        close: () => cancel(),
      });
    },
  );

  createEffect(
    () => visible(),
    (shown) => {
      if (shown) return;
      collapse(false);
      cancelDmReadWidthPreview();
      setAnnouncement("");
    },
  );

  createEffect(
    () => ({ narrow: narrow(), preview: narrow() ? preview() : null }),
    ({ narrow: isNarrow, preview: currentPreview }) => {
      if (!isNarrow) return;
      if (currentPreview !== null) cancelDmReadWidthPreview();
      setDraft("");
      setOpen(false);
    },
  );

  createEffect(
    () => ({ adjustable: adjustable(), preview: preview() }),
    ({ adjustable: canAdjust, preview: currentPreview }) => {
      if (canAdjust || currentPreview === null) return;
      cancelDmReadWidthPreview();
    },
  );

  createEffect(
    () => ({ measured: measured(), preview: preview() }),
    ({ measured: active, preview: currentPreview }) => {
      if (active || currentPreview === null) return;
      cancelDmReadWidthPreview();
    },
  );

  let lastRevision = untrack(() => revision());
  createEffect(
    () => {
      const rev = revision();
      const isOpen = open();
      return { revision: rev, open: isOpen, preview: isOpen ? preview() : null };
    },
    ({ revision: rev, open: isOpen, preview: currentPreview }) => {
      if (rev === lastRevision) return;
      lastRevision = rev;
      if (!isOpen && currentPreview === null) return;
      const hadFocus = rootEl?.contains(document.activeElement) ?? false;
      setOpen(false);
      setDraft("");
      if (hadFocus) focusSummary();
    },
  );

  onCleanup(() => {
    cancelDmReadWidthPreview();
  });

  return (
    <Show when={!narrow()}>
      <div class="settings-chat-width" ref={rootEl}>
        <Disclosure
          class="settings-fold settings-chat-width__fold"
          summaryClass="settings-fold__summary"
          open={open()}
          onToggle={handleToggle}
          summary={
            <>
              <span class="settings-fold__text">
                <span class="settings-fold__label">{t("settings.preferences.chatWidth")}</span>
              </span>
              <span class="settings-fold__value">{summaryValue()}</span>
            </>
          }
        >
          <Show when={open()}>
            <form
              class="settings-chat-width__form"
              aria-label={t("settings.preferences.chatWidth")}
              novalidate
              onSubmit={submit}
            >
              <p class="settings-chat-width__scope" id={scopeId}>
                {scopeText()}
              </p>
              <div class="settings-chat-width__controls">
                <IconButton
                  class="settings-chat-width__step"
                  icon="minus"
                  size="md"
                  variant="quiet"
                  label={t("settings.preferences.chatWidthNarrower")}
                  disabled={stepDisabled(-DM_READ_WIDTH_KEY_LARGE_STEP)}
                  onClick={() => step(-DM_READ_WIDTH_KEY_LARGE_STEP)}
                />
                <label class="settings-chat-width__unit" for={inputId}>
                  <Input
                    id={inputId}
                    ref={(element) => {
                      inputEl = element;
                    }}
                    class="settings-chat-width__input"
                    type="number"
                    inputmode="numeric"
                    min={DM_READ_WIDTH_MIN}
                    max={max()}
                    step="1"
                    value={draft()}
                    disabled={!adjustable()}
                    ariaLabel={t("settings.preferences.chatWidth")}
                    ariaInvalid={draftInvalid()}
                    ariaDescribedBy={describedBy()}
                    onInput={(event) => onDraftInput(event.currentTarget.value)}
                  />
                  <span class="settings-chat-width__px" aria-hidden="true">
                    px
                  </span>
                </label>
                <IconButton
                  class="settings-chat-width__step"
                  icon="plus"
                  size="md"
                  variant="quiet"
                  label={t("settings.preferences.chatWidthWider")}
                  disabled={stepDisabled(DM_READ_WIDTH_KEY_LARGE_STEP)}
                  onClick={() => step(DM_READ_WIDTH_KEY_LARGE_STEP)}
                />
              </div>
              <p class="settings-chat-width__range" id={rangeId}>
                {rangeText()}
              </p>
              <Show when={draftInvalid()}>
                <p class="field__error" id={errorId} role="alert">
                  {t("settings.preferences.chatWidthInvalid", { max: max() })}
                </p>
              </Show>
              <p class="settings-chat-width__help" id={helpId}>
                {helpText()}
              </p>
              <div class="settings-chat-width__foot">
                <Button
                  variant="quiet"
                  type="button"
                  disabled={pref() === null}
                  onClick={restoreDefault}
                >
                  {t("settings.labs.reset")}
                </Button>
                <div class="settings-chat-width__actions">
                  <Button variant="quiet" type="button" onClick={cancel}>
                    {t("common.cancel")}
                  </Button>
                  <Button variant="primary" type="submit" disabled={draftInvalid()}>
                    {t("chat.selection.done")}
                  </Button>
                </div>
              </div>
            </form>
          </Show>
        </Disclosure>
        <span class="sr-only" role="status" aria-live="polite">
          {announcement()}
        </span>
      </div>
    </Show>
  );
}
