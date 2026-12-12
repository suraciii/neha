import { Dynamic } from "@solidjs/web";
import { createMemo, createSignal, For, Show, untrack } from "solid-js";

import type { BotPicture } from "@/shared/api";
import { t } from "@/shared/i18n";
import { sameJson } from "@/shared/lib/same-json";
import DialogShell from "@/shared/ui/DialogShell";
import BotAvatar from "./BotAvatar";
import type { AnyAvatarEngine, AvatarChangeMeta } from "./engine";
import { AVATAR_ENGINES, describePicture, resolvePicture, savePreferredEngine } from "./engines";
import { pictureColour } from "./palette";

export interface BotPictureEditorProps {
  name: string;
  picture: BotPicture;
  disabled?: boolean;
  /** Optional engine list override; defaults to the built-in registry. */
  engines?: readonly AnyAvatarEngine[];
  /** Show an integrated XL live preview and visible summary above the controls. */
  showPreview?: boolean;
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
  const resolved = createMemo(() => resolvePicture(props.picture, props.name, engines()));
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
    props.onChange(next);
  }

  function handleControlChange(next: BotPicture, meta?: AvatarChangeMeta) {
    drafts.set(next.engine, next);
    props.onChange(next, meta);
  }

  const summary = () => describePicture(resolved().picture, props.name, engines());

  return (
    <div class="bpe">
      <Show
        when={props.showPreview}
        fallback={
          <span class="bpe__legend" role="status" aria-live="polite">
            {summary()}
          </span>
        }
      >
        <div class="bpe__preview">
          <BotAvatar
            name={props.name}
            picture={resolved().picture}
            size="xl"
            pose="front"
            engines={engines()}
          />
          <p class="bpe__summary" role="status" aria-live="polite">
            {summary()}
          </p>
        </div>
      </Show>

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
  const engines = () => props.engines ?? AVATAR_ENGINES;
  const baseline = untrack(() => resolvePicture(props.initial, props.name, engines()).picture);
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
        engines={engines()}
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
