import { Dynamic } from "@solidjs/web";
import { createMemo, createSignal, For, Show, untrack } from "solid-js";

import type { BotPicture } from "@/shared/api";
import { t } from "@/shared/i18n";
import { sameJson } from "@/shared/lib/primitives";
import DialogShell from "@/shared/ui/DialogShell";
import BotAvatar from "./BotAvatar";
import type { AnyAvatarEngine, AvatarChangeMeta } from "./engine";
import {
  ALL_AVATAR_ENGINES,
  AVATAR_ENGINES,
  describePicture,
  resolvePicture,
  savePreferredEngine,
  type VermilionChatCue,
  type VermilionCue,
} from "./engines";
import { pictureColour } from "./palette";
import type { BotState } from "./types";

export interface BotPictureEditorProps {
  name: string;
  picture: BotPicture;
  disabled?: boolean;
  /** Optional engine list override; defaults to the built-in registry. */
  engines?: readonly AnyAvatarEngine[];
  /** Show an integrated XL live preview and visible summary above the controls. */
  showPreview?: boolean;
  /** Optional controlled state for live motion previews in external previews. */
  previewState?: BotState;
  onPreviewState?: (state: BotState) => void;
  onChange: (picture: BotPicture, meta?: AvatarChangeMeta) => void;
}

/**
 * Shared multi-engine Bot picture editor used by both New Bot and the Bot
 * details panel.
 *
 * When only one avatar engine is registered, the series switcher hides itself
 * so the surface stays quiet; adding a second engine automatically reveals the
 * visual series selector with stable WYSIWYG thumbnails, per-engine draft
 * memory, and compatible-trait inheritance (such as preserving the coat colour).
 */
export function BotPictureEditor(props: BotPictureEditorProps) {
  const engines = () => props.engines ?? AVATAR_ENGINES;
  // Resolve persisted legacy pictures (such as `dice`) through the complete
  // registry when using default engines so opening the editor never rewrites
  // an existing Bot's picture before the owner selects a replacement.
  const lookupEngines = () => props.engines ?? ALL_AVATAR_ENGINES;
  const resolved = createMemo(() => resolvePicture(props.picture, props.name, lookupEngines()));
  const [localPreviewState, setLocalPreviewState] = createSignal<BotState>("idle");
  const [previewCue, setPreviewCue] = createSignal<VermilionChatCue | null>(null);
  let previewCueSeq = 0;
  const triggerPreviewCue = (cue: VermilionCue | null) => {
    if (cue === null) {
      setPreviewCue(null);
      return;
    }
    previewCueSeq += 1;
    setPreviewCue({ cue, seq: previewCueSeq });
  };
  const previewState = () => props.previewState ?? localPreviewState();
  const updatePreviewState = (next: BotState) => {
    setLocalPreviewState(next);
    props.onPreviewState?.(next);
  };
  const [announcement, setAnnouncement] = createSignal<{
    text: string;
    picture: BotPicture;
    seq: number;
  } | null>(null);
  let announcementSeq = 0;
  // Session-local draft cache per engine id: populated once on first preview so
  // unvisited thumbnails stay stable across edits and clicking a series selects
  // the exact picture shown on its thumbnail.
  const drafts = new Map<string, BotPicture>();

  function previewFor(engine: AnyAvatarEngine): BotPicture {
    const current = resolved().picture;
    if (engine.id === resolved().engine.id) return current;
    const cached = drafts.get(engine.id);
    if (cached && engine.isValid(cached)) {
      const activeColour = pictureColour(current);
      if (activeColour !== null && pictureColour(cached) !== null) {
        const synced = { ...cached, colour: activeColour } as BotPicture;
        if (engine.isValid(synced)) return synced;
      }
      return cached;
    }
    const adapted = engine.adaptFrom(current, props.name);
    drafts.set(engine.id, adapted);
    return adapted;
  }

  function selectEngine(engine: AnyAvatarEngine) {
    if (props.disabled) return;
    const current = resolved();
    if (engine.id === current.engine.id) return;
    drafts.set(current.engine.id, current.picture);
    const next = previewFor(engine);
    drafts.set(engine.id, next);
    setAnnouncement(null);
    updatePreviewState("idle");
    setPreviewCue(null);
    props.onChange(next);
  }

  function handleControlChange(next: BotPicture, meta?: AvatarChangeMeta) {
    drafts.set(next.engine, next);
    if (meta?.announcement) {
      announcementSeq += 1;
      setAnnouncement({ text: meta.announcement, picture: next, seq: announcementSeq });
    } else {
      setAnnouncement(null);
    }
    props.onChange(next, meta);
  }

  // Only keep a transient action announcement while the rendered picture still
  // matches the one that produced it; external changes (such as typing a Bot
  // name in New Bot) immediately clear it.
  const activeAnnouncement = () => {
    const current = announcement();
    if (current === null) return null;
    return sameJson(current.picture, resolved().picture) ? current : null;
  };
  const summary = () =>
    activeAnnouncement()?.text ?? describePicture(resolved().picture, props.name, lookupEngines());
  // Re-keying the live region child on every explicit announcement or summary
  // change forces a genuine DOM node replacement so consecutive identical rolls
  // re-announce reliably to assistive tech without visual flicker.
  const liveEntry = createMemo(() => ({
    seq: activeAnnouncement()?.seq ?? 0,
    text: summary(),
  }));

  return (
    <div class="bpe">
      <Show when={props.showPreview}>
        <div class="bpe__preview">
          <BotAvatar
            name={props.name}
            picture={resolved().picture}
            state={previewState()}
            chatCue={resolved().engine.id === "vermilion" ? previewCue() : null}
            size="xl"
            pose="front"
            engines={lookupEngines()}
          />
          <p class="bpe__summary" aria-hidden="true">
            {summary()}
          </p>
        </div>
      </Show>
      <span class="bpe__legend" role="status" aria-live="polite" aria-atomic="true">
        <Show when={liveEntry()} keyed>
          {(entry) => <span>{entry.text}</span>}
        </Show>
      </span>

      <Show when={engines().length > 1}>
        <fieldset class="bpe__series">
          <legend class="bpe__legend">{t("bot.picture.series")}</legend>
          <div class="bpe__series-list">
            <For each={engines()}>
              {(engine) => {
                const selected = () => engine.id === resolved().engine.id;
                return (
                  <button
                    class={`bpe__engine${selected() ? " is-selected" : ""}`}
                    type="button"
                    data-avatar-series={engine.id}
                    aria-pressed={selected() ? "true" : "false"}
                    disabled={props.disabled}
                    onClick={() => selectEngine(engine)}
                  >
                    <BotAvatar
                      name={props.name}
                      picture={previewFor(engine)}
                      size="sm"
                      engines={engines()}
                    />
                    <span class="bpe__engine-label">{t(engine.labelKey)}</span>
                  </button>
                );
              }}
            </For>
          </div>
        </fieldset>
      </Show>

      <Dynamic
        component={resolved().engine.Controls}
        picture={resolved().picture}
        name={props.name}
        disabled={props.disabled}
        previewState={props.showPreview || props.onPreviewState ? previewState() : undefined}
        onPreviewState={props.showPreview || props.onPreviewState ? updatePreviewState : undefined}
        previewCue={props.showPreview ? previewCue() : undefined}
        onPreviewCue={props.showPreview ? triggerPreviewCue : undefined}
        onChange={handleControlChange}
      />
    </div>
  );
}

export interface BotPictureDialogProps {
  name: string;
  initial: BotPicture | null | undefined;
  busy?: boolean;
  engines?: readonly AnyAvatarEngine[];
  onClose: () => void;
  onSave: (picture: BotPicture) => Promise<boolean>;
}

/**
 * Modal / mobile-sheet wrapper around BotPictureEditor for editing an existing
 * Bot's picture. Writes a single update only when the owner confirms Save.
 */
export function BotPictureDialog(props: BotPictureDialogProps) {
  const lookupEngines = () => props.engines ?? ALL_AVATAR_ENGINES;
  const baseline = untrack(
    () => resolvePicture(props.initial, props.name, lookupEngines()).picture,
  );
  const [draft, setDraft] = createSignal<BotPicture>(baseline);
  const [saving, setSaving] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  const busy = () => saving() || props.busy === true;
  const changed = () => !sameJson(draft(), baseline);

  function close() {
    if (busy()) return;
    props.onClose();
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy() || !changed()) return;
    setError(null);
    setSaving(true);
    let saved = false;
    try {
      saved = await props.onSave(draft());
    } catch {
      saved = false;
    } finally {
      setSaving(false);
    }
    if (saved) {
      savePreferredEngine(draft().engine);
      props.onClose();
      return;
    }
    setError(t("bot.picture.error"));
  }

  return (
    <DialogShell
      title={t("bot.picture.title")}
      closeLabel={t("bot.picture.close")}
      size="sm"
      busy={busy()}
      class="bpe-dialog"
      onClose={close}
      onSubmit={(event) => void submit(event)}
      footer={{
        cancel: {
          label: t("bot.picture.cancel"),
          onClick: close,
          disabled: busy(),
        },
        confirm: {
          label: saving() ? t("bot.picture.saving") : t("bot.picture.save"),
          tone: "primary",
          disabled: busy() || !changed(),
        },
      }}
    >
      <BotPictureEditor
        name={props.name}
        picture={draft()}
        disabled={busy()}
        engines={props.engines}
        showPreview
        onChange={(next) => {
          setError(null);
          setDraft(next);
        }}
      />
      <Show when={error()}>
        {(message) => (
          <p class="field__error" role="alert">
            {message()}
          </p>
        )}
      </Show>
    </DialogShell>
  );
}
