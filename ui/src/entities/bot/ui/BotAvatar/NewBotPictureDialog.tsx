import type { JSX } from "@solidjs/web";
import { createSignal, For, onCleanup, Show, untrack } from "solid-js";

import type {
  BotPicture,
  CatCoatsId,
  CatEarsId,
  GrokbotGaze,
  GrokbotShape,
  GummyMaterial,
  PixelGuildCompanion,
  PixelGuildVariant,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { rollNextD20 } from "@/shared/lib/bots";
import { createNarrowViewport, dataAttrs } from "@/shared/lib/interaction";
import { sameJson } from "@/shared/lib/primitives";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import BotAvatar from "./BotAvatar";
import ColourPicker from "./ColourPicker";
import type { BotPictureEngine } from "./engine";
import {
  ALL_AVATAR_ENGINES,
  AVATAR_ENGINES,
  CAT_COATS_IDS,
  CAT_EARS_IDS,
  describePicture,
  GROKBOT_GAZES,
  GROKBOT_SHAPES,
  GUMMY_MATERIALS,
  nextGrokbotLook,
  nextGummyMaterial,
  nextPixelGuildLook,
  PIXEL_GUILD_COMPANIONS,
  PIXEL_GUILD_VARIANTS,
  resolvePicture,
  VERMILION_CUE_LABEL_KEYS,
  VERMILION_CUES,
  type VermilionChatCue,
  type VermilionCue,
} from "./engines";
import {
  CAT_COATS_LABEL_KEYS,
  CAT_EARS_LABEL_KEYS,
  nextCatOption,
} from "./engines/cats/CatControls";
import { GROKBOT_SHAPE_LABEL_KEYS } from "./engines/grokbot/GrokbotControls";
import { gummyMaterialLabel } from "./engines/gummy/GummyControls";
import { pixelGuildLabel } from "./engines/pixelGuild/PixelGuildControls";
import { botColour, botColourLabel, pictureColour } from "./palette";
import type { BotState } from "./types";

import "./NewBotPictureDialog.css";

/** The detail panel a style is currently adjusting. */
type PicturePanel = "looks" | "colour" | "variant";

/**
 * Everything the New Bot picture subpage remembers while it is closed.
 *
 * `pictures` and `panels` keep each style where the User left it. `pickedColours`
 * records the styles whose colour the User chose by hand: those keep the chosen
 * colour across name edits and later openings, while every other style keeps
 * deriving its colour from the Bot's name.
 */
export interface NewBotPictureDraft {
  pictures: Partial<Record<BotPictureEngine, BotPicture>>;
  panels: Partial<Record<BotPictureEngine, PicturePanel>>;
  pickedColours: BotPictureEngine[];
}

export interface NewBotPictureDialogProps {
  name: string;
  /** The committed picture the form opened with; it is the first style's appearance. */
  picture: BotPicture;
  /** The previous draft, so reopening resumes every style where it was left. */
  draft?: NewBotPictureDraft;
  /** Leave without applying anything: the form's opening or committed picture is untouched. */
  onCancel: () => void;
  /** Apply the current style's picture, the full draft, and whether its colour was hand-picked. */
  onDone: (picture: BotPicture, draft: NewBotPictureDraft, colourChanged: boolean) => void;
}

interface PanelSpec {
  id: PicturePanel;
  labelKey: MessageKey;
}

// The detail panels each style offers, in tab order. A style with one panel
// shows its name as a plain label; two or more become selectable tabs. Gaze
// (Grok Bot) and outfit (Pixel Guild) both live in the `variant` panel.
const STYLE_PANELS: Record<BotPictureEngine, readonly PanelSpec[]> = {
  vermilion: [{ id: "looks", labelKey: "bot.picture.vermilion.motion" }],
  gummy: [{ id: "looks", labelKey: "bot.picture.gummy.material" }],
  dice: [{ id: "colour", labelKey: "bot.picture.colour" }],
  grokbot: [
    { id: "looks", labelKey: "bot.picture.grokbot.shape" },
    { id: "colour", labelKey: "bot.picture.colour" },
    { id: "variant", labelKey: "bot.picture.gaze" },
  ],
  cat_ears: [
    { id: "looks", labelKey: "bot.picture.look" },
    { id: "colour", labelKey: "bot.picture.colour" },
  ],
  cat_coats: [{ id: "looks", labelKey: "bot.picture.coat" }],
  pixel_guild: [
    { id: "looks", labelKey: "bot.picture.character" },
    { id: "variant", labelKey: "bot.picture.outfit" },
  ],
};

// The cat's motion preview walks the same live states the Chat shows, and
// stops back at idle: a preview never becomes part of the saved picture.
const CAT_MOTION: readonly { state: BotState; labelKey: MessageKey }[] = [
  { state: "thinking", labelKey: "bot.picture.cats.state.thinking" },
  { state: "working", labelKey: "bot.picture.cats.state.working" },
  { state: "waiting", labelKey: "bot.picture.cats.state.waiting" },
  { state: "blocked", labelKey: "bot.picture.cats.state.blocked" },
  { state: "done", labelKey: "bot.picture.cats.state.done" },
];

const MOTION_INTERVAL = 1650;

type OptionAttribute =
  | "data-gummy-material-option"
  | "data-cat-option"
  | "data-grokbot-shape-option"
  | "data-grokbot-gaze-option"
  | "data-pixel-companion-option"
  | "data-pixel-variant-option";

// Stable option rows per style: For keys by identity, so an option keeps its
// button (and the keyboard focus on it) while the picture behind it changes.
interface PictureOption {
  value: string;
  attribute: OptionAttribute;
}

const LOOK_OPTIONS: Record<BotPictureEngine, readonly PictureOption[]> = {
  vermilion: [],
  gummy: GUMMY_MATERIALS.map((material) => ({
    value: material,
    attribute: "data-gummy-material-option",
  })),
  dice: [],
  grokbot: GROKBOT_SHAPES.map((shape) => ({
    value: shape,
    attribute: "data-grokbot-shape-option",
  })),
  cat_ears: CAT_EARS_IDS.map((cat) => ({ value: cat, attribute: "data-cat-option" })),
  cat_coats: CAT_COATS_IDS.map((cat) => ({ value: cat, attribute: "data-cat-option" })),
  pixel_guild: PIXEL_GUILD_COMPANIONS.map((companion) => ({
    value: companion,
    attribute: "data-pixel-companion-option",
  })),
};

// Gaze and outfit options are real thumbnails of the style with that variant
// applied; the name is only the accessible name.
const VARIANT_OPTIONS: Record<BotPictureEngine, readonly PictureOption[]> = {
  vermilion: [],
  gummy: [],
  dice: [],
  grokbot: GROKBOT_GAZES.map((gaze) => ({ value: gaze, attribute: "data-grokbot-gaze-option" })),
  cat_ears: [],
  cat_coats: [],
  pixel_guild: PIXEL_GUILD_VARIANTS.map((variant) => ({
    value: variant,
    attribute: "data-pixel-variant-option",
  })),
};

type EditorPictures = Record<BotPictureEngine, BotPicture>;
type EditorPicked = Record<BotPictureEngine, boolean>;

interface EditorState {
  id: BotPictureEngine;
  pictures: EditorPictures;
  panels: Partial<Record<BotPictureEngine, PicturePanel>>;
  picked: EditorPicked;
}

// The picture one option describes, applied to the current style picture.
function optionPicture(picture: BotPicture, option: PictureOption): BotPicture | null {
  switch (option.attribute) {
    case "data-gummy-material-option":
      return { engine: "gummy", material: option.value as GummyMaterial };
    case "data-grokbot-shape-option":
      return picture.engine === "grokbot"
        ? { ...picture, shape: option.value as GrokbotShape }
        : null;
    case "data-cat-option":
      if (picture.engine === "cat_ears") return { ...picture, cat: option.value as CatEarsId };
      if (picture.engine === "cat_coats") return { ...picture, cat: option.value as CatCoatsId };
      return null;
    case "data-grokbot-gaze-option":
      return picture.engine === "grokbot"
        ? { ...picture, gaze: option.value as GrokbotGaze }
        : null;
    case "data-pixel-companion-option":
      return picture.engine === "pixel_guild"
        ? { ...picture, companion: option.value as PixelGuildCompanion }
        : null;
    case "data-pixel-variant-option":
      return picture.engine === "pixel_guild"
        ? { ...picture, variant: option.value as PixelGuildVariant }
        : null;
  }
}

function optionLabel(picture: BotPicture, option: PictureOption, name: string): string {
  const next = optionPicture(picture, option);
  switch (option.attribute) {
    case "data-gummy-material-option":
      return gummyMaterialLabel(option.value as GummyMaterial);
    case "data-grokbot-shape-option":
      return t(GROKBOT_SHAPE_LABEL_KEYS[option.value as GrokbotShape]);
    case "data-cat-option":
      return picture.engine === "cat_coats"
        ? t(CAT_COATS_LABEL_KEYS[option.value as CatCoatsId])
        : t(CAT_EARS_LABEL_KEYS[option.value as CatEarsId]);
    case "data-pixel-companion-option":
      return picture.engine === "pixel_guild"
        ? pixelGuildLabel(option.value as PixelGuildCompanion, picture.variant)
        : "";
    case "data-grokbot-gaze-option":
    case "data-pixel-variant-option":
      return next === null ? "" : describePicture(next, name);
  }
}

// A random change for each style, built from the same "next" helpers the old
// editor's shuffle controls use: a random step never repeats the current look,
// and it keeps the colour the User already chose.
function randomPicture(picture: BotPicture): BotPicture {
  switch (picture.engine) {
    case "vermilion":
      return picture;
    case "gummy":
      return { engine: "gummy", material: nextGummyMaterial(picture.material) };
    case "dice":
      return { ...picture, value: rollNextD20(picture.value) };
    case "grokbot": {
      const look = nextGrokbotLook(picture);
      return { ...picture, shape: look.shape, gaze: look.gaze };
    }
    case "cat_ears":
      return { ...picture, cat: nextCatOption(CAT_EARS_IDS, picture.cat) };
    case "cat_coats":
      return { ...picture, cat: nextCatOption(CAT_COATS_IDS, picture.cat) };
    case "pixel_guild": {
      const look = nextPixelGuildLook(picture);
      return { ...picture, companion: look.companion, variant: look.variant };
    }
  }
}

function isCatEngine(engine: BotPictureEngine): boolean {
  return engine === "cat_ears" || engine === "cat_coats";
}

function hasMotionPreview(engine: BotPictureEngine): boolean {
  return isCatEngine(engine) || engine === "vermilion";
}

// A picture option is a pure thumbnail: the button carries the option's
// accessible name and its original data attribute, while every visible label
// and tooltip stays out of the subpage.
function OptionButton(props: {
  option: PictureOption;
  label: string;
  selected: boolean;
  onPick: () => void;
  children: JSX.Element;
}) {
  return (
    <button
      {...dataAttrs({ [props.option.attribute]: props.option.value })}
      class={`nbp__option${props.selected ? " is-selected" : ""}`}
      type="button"
      aria-label={props.label}
      aria-pressed={props.selected ? "true" : "false"}
      onClick={() => {
        if (!props.selected) props.onPick();
      }}
    >
      {props.children}
    </button>
  );
}

function seedState(
  current: BotPicture,
  name: string,
  draft: NewBotPictureDraft | undefined,
): EditorState {
  const resolved = resolvePicture(current, name, ALL_AVATAR_ENGINES);
  const trimmed = name.trim();
  const picked = {} as EditorPicked;
  const pictures = {} as EditorPictures;
  for (const engine of AVATAR_ENGINES) {
    const saved = draft?.pictures?.[engine.id];
    const valid = saved != null && engine.isValid(saved);
    let picture: BotPicture = valid ? saved : engine.adaptFrom(resolved.picture, name);
    const wasPicked = valid && draft?.pickedColours?.includes(engine.id) === true;
    if (valid && !wasPicked && trimmed !== "") {
      // A colour the User did not pick follows the name, exactly as the form's
      // name-derived preview does; the style's pose or value is remembered.
      const tinted = { ...picture, colour: botColour(trimmed) } as BotPicture;
      if (pictureColour(picture) !== null && engine.isValid(tinted)) picture = tinted;
    }
    pictures[engine.id] = picture;
    picked[engine.id] = wasPicked && pictureColour(picture) !== null;
  }
  // The form's committed picture is the current appearance and wins for its
  // style; the draft only fills the other five styles in. The form already
  // re-derives an unpicked colour from the name before it opens this subpage.
  pictures[resolved.engine.id] = resolved.picture;
  if (!(resolved.engine.id in picked)) {
    picked[resolved.engine.id] =
      draft?.pickedColours?.includes(resolved.engine.id) === true &&
      pictureColour(resolved.picture) !== null;
  }
  return {
    id: resolved.engine.id,
    pictures,
    panels: { ...draft?.panels },
    picked,
  };
}

export function NewBotPictureDialog(props: NewBotPictureDialogProps) {
  const initial = untrack(() => seedState(props.picture, props.name, props.draft));
  const [state, setState] = createSignal<EditorState>(initial);
  const [history, setHistory] = createSignal<EditorState[]>([]);
  const [announcement, setAnnouncement] = createSignal<string>();
  const [motion, setMotion] = createSignal(-1);
  const [vermilionCue, setVermilionCue] = createSignal<VermilionChatCue | null>(null);
  let vermilionCueSeq = 0;
  const narrow = createNarrowViewport();
  const seriesRefs = new Map<BotPictureEngine, HTMLButtonElement>();
  let timer: ReturnType<typeof setInterval> | undefined;

  const current = () => state().pictures[state().id];
  const panels = () => STYLE_PANELS[state().id];
  const activePanel = (): PicturePanel => {
    const chosen = state().panels[state().id];
    if (chosen !== undefined && panels().some((panel) => panel.id === chosen)) return chosen;
    return panels()[0]?.id ?? "looks";
  };
  const activeLabel = () => {
    const active = activePanel();
    return panels().find((panel) => panel.id === active)?.labelKey ?? "bot.picture.adjust";
  };
  const showsRandom = () =>
    state().id === "dice" || (state().id !== "vermilion" && activePanel() === "looks");
  const canUndo = () => history().length > 0;

  const playing = () => motion() >= 0;
  const motionEntry = () =>
    playing() && isCatEngine(state().id) ? CAT_MOTION[motion()] : undefined;
  const vermilionEntry = (): VermilionCue | undefined =>
    playing() && state().id === "vermilion" ? VERMILION_CUES[motion()] : undefined;
  const motionLabel = () => {
    const cat = motionEntry();
    if (cat !== undefined) return t(cat.labelKey);
    const cue = vermilionEntry();
    if (cue !== undefined) return t(VERMILION_CUE_LABEL_KEYS[cue]);
    return t("bot.picture.previewMotion");
  };

  function clearTimer() {
    if (timer !== undefined) {
      clearInterval(timer);
      timer = undefined;
    }
  }

  function stopMotion() {
    clearTimer();
    setMotion(-1);
    setVermilionCue(null);
  }

  function playSingleVermilionCue(cue: VermilionCue) {
    clearTimer();
    setMotion(-1);
    vermilionCueSeq += 1;
    setVermilionCue({ cue, seq: vermilionCueSeq });
  }

  function toggleMotion() {
    const engineId = state().id;
    if (!hasMotionPreview(engineId)) return;
    if (playing()) {
      stopMotion();
      return;
    }
    setMotion(0);
    if (engineId === "vermilion") {
      const first = VERMILION_CUES[0];
      if (first) {
        vermilionCueSeq += 1;
        setVermilionCue({ cue: first, seq: vermilionCueSeq });
      }
      timer = setInterval(() => {
        const next = motion() + 1;
        if (next >= VERMILION_CUES.length) {
          stopMotion();
          return;
        }
        setMotion(next);
        const cue = VERMILION_CUES[next];
        if (cue) {
          vermilionCueSeq += 1;
          setVermilionCue({ cue, seq: vermilionCueSeq });
        }
      }, MOTION_INTERVAL);
      return;
    }
    timer = setInterval(() => {
      const next = motion() + 1;
      if (next >= CAT_MOTION.length) stopMotion();
      else setMotion(next);
    }, MOTION_INTERVAL);
  }

  // Undo follows visible edits in order, including switches between styles.
  // Each snapshot shares the unmodified styles. Browsing panels isn't an edit.
  function edit(next: EditorState) {
    stopMotion();
    setAnnouncement(undefined);
    const previous = state();
    setHistory((entries) => [...entries.slice(-63), previous]);
    setState(next);
  }

  function commit(next: BotPicture, colourChanged = false) {
    const known = state();
    const id = known.id;
    if (sameJson(next, current())) return;
    edit({
      ...known,
      pictures: { ...known.pictures, [id]: next },
      picked: colourChanged ? { ...known.picked, [id]: true } : known.picked,
    });
  }

  function undo() {
    const last = history().at(-1);
    if (last === undefined) return;
    stopMotion();
    setAnnouncement(undefined);
    setHistory((entries) => entries.slice(0, -1));
    setState(last);
  }

  function selectStyle(id: BotPictureEngine) {
    if (id === state().id) return;
    edit({ ...state(), id });
  }

  function selectPanel(panel: PicturePanel) {
    stopMotion();
    setState((known) => ({
      ...known,
      panels: { ...known.panels, [known.id]: panel },
    }));
  }

  function shuffle() {
    const next = randomPicture(current());
    commit(next);
    // A new pose or shape can leave the engine's colour and gaze summary unchanged.
    if (next.engine === "dice" || next.engine === "grokbot") {
      const key =
        next.engine === "dice" ? "bot.picture.dice.updated" : "bot.picture.grokbot.updated";
      setAnnouncement(t(key, { colour: botColourLabel(next.colour) }));
    }
  }

  function cancel() {
    stopMotion();
    props.onCancel();
  }

  function done() {
    stopMotion();
    const id = state().id;
    const picture = state().pictures[id];
    const pictures: Partial<Record<BotPictureEngine, BotPicture>> = { ...state().pictures };
    const pickedColours = (Object.keys(state().picked) as BotPictureEngine[]).filter(
      (engineId) => state().picked[engineId] === true,
    );
    props.onDone(
      picture,
      { pictures, panels: { ...state().panels }, pickedColours },
      state().picked[id] === true && pictureColour(picture) !== null,
    );
  }

  // The subpage owns Cmd/Ctrl+Z for its own picture stack. Escape (and the
  // phone's system Back, which the form forwards through the dialog's shortcut
  // layer) goes through DialogShell's onEscape below.
  function onKeyDown(event: KeyboardEvent) {
    if (event.isComposing || event.keyCode === 229) return;
    const modifier = (event.metaKey || event.ctrlKey) && !event.altKey && !event.shiftKey;
    if (modifier && event.key.toLowerCase() === "z") {
      if (!canUndo()) return;
      event.preventDefault();
      undo();
    }
  }
  document.addEventListener("keydown", onKeyDown, true);
  onCleanup(() => document.removeEventListener("keydown", onKeyDown, true));
  onCleanup(clearTimer);

  // The styles are one horizontal rail: Left/Right step through them in the
  // rail's order, wrapping at either end, and keep keyboard focus on the
  // selected style so the next arrow press moves from there.
  function moveStyle(event: KeyboardEvent, id: BotPictureEngine) {
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
    const count = AVATAR_ENGINES.length;
    const at = AVATAR_ENGINES.findIndex((known) => known.id === id);
    if (at < 0) return;
    event.preventDefault();
    const offset = event.key === "ArrowLeft" ? -1 : event.key === "ArrowRight" ? 1 : 0;
    const next =
      event.key === "Home" ? 0 : event.key === "End" ? count - 1 : (at + offset + count) % count;
    const target = AVATAR_ENGINES[next];
    if (target === undefined) return;
    selectStyle(target.id);
    seriesRefs.get(target.id)?.focus({ preventScroll: true });
  }

  return (
    <DialogShell
      title={t("bot.picture.title")}
      closeLabel={t("bot.picture.close")}
      size="sm"
      class="new-bot-picture"
      footerClass="new-bot-picture__foot"
      onClose={cancel}
      onEscape={() => {
        // A running cat preview is the first layer Escape — or the phone Back
        // that forwards into this dialog's shortcut layer — peels off.
        if (!playing()) return true;
        stopMotion();
        return false;
      }}
      initialFocus={() => seriesRefs.get(state().id)}
      footer={{
        cancel: narrow() ? undefined : { label: t("common.cancel"), onClick: cancel },
        confirm: { label: t("bot.picture.done"), tone: "primary", onClick: done },
      }}
    >
      <div class="nbp" data-engine={state().id}>
        <div class="nbp__hero">
          <BotAvatar
            name={props.name}
            picture={current()}
            state={isCatEngine(state().id) ? (motionEntry()?.state ?? "idle") : "idle"}
            chatCue={state().id === "vermilion" ? vermilionCue() : null}
            size="xl"
            pose="front"
          />
          <Show when={hasMotionPreview(state().id)}>
            <button
              type="button"
              class="nbp__motion"
              data-picture-motion
              aria-label={
                playing()
                  ? `${t("bot.picture.previewStop")} · ${motionLabel()}`
                  : t("bot.picture.previewMotion")
              }
              aria-pressed={playing() ? "true" : "false"}
              onClick={toggleMotion}
            >
              <Icon name={playing() ? "stop" : "play"} size="sm" />
              <span>{motionLabel()}</span>
            </button>
          </Show>
        </div>
        <span class="sr-only" role="status" aria-live="polite" aria-atomic="true">
          {/* Replacing just the child lets consecutive identical messages be announced. */}
          <Show when={current()} keyed>
            {(picture) => <span>{announcement() ?? describePicture(picture, props.name)}</span>}
          </Show>
        </span>

        <fieldset class="nbp__styles">
          <legend class="sr-only">{t("bot.picture.series")}</legend>
          <div class="nbp__style-row">
            <For each={AVATAR_ENGINES}>
              {(known) => {
                const selected = () => known.id === state().id;
                return (
                  <button
                    ref={(element) => {
                      seriesRefs.set(known.id, element);
                    }}
                    type="button"
                    class={`nbp__style${selected() ? " is-selected" : ""}`}
                    data-avatar-series={known.id}
                    aria-label={t(known.labelKey)}
                    aria-pressed={selected() ? "true" : "false"}
                    onClick={() => selectStyle(known.id)}
                    onKeyDown={(event) => moveStyle(event, known.id)}
                  >
                    <BotAvatar name={props.name} picture={state().pictures[known.id]} size="md" />
                  </button>
                );
              }}
            </For>
          </div>
        </fieldset>

        <div class="nbp__bar">
          <fieldset class="nbp__traits">
            <legend class="sr-only">{t("bot.picture.adjust")}</legend>
            <div class="nbp__traits-list">
              <For each={panels()}>
                {(panel) => {
                  const selected = () => activePanel() === panel.id;
                  return (
                    <Show
                      when={panels().length > 1}
                      fallback={
                        <span
                          class={`nbp__trait-label${selected() ? " is-selected" : ""}`}
                          data-trait={panel.id}
                        >
                          {t(panel.labelKey)}
                        </span>
                      }
                    >
                      <button
                        type="button"
                        class={`nbp__trait${selected() ? " is-selected" : ""}`}
                        data-trait={panel.id}
                        aria-pressed={selected() ? "true" : "false"}
                        onClick={() => selectPanel(panel.id)}
                      >
                        {t(panel.labelKey)}
                      </button>
                    </Show>
                  );
                }}
              </For>
            </div>
          </fieldset>
          <div class="nbp__assist">
            <Show when={showsRandom()}>
              <Button
                size="sm"
                variant="ghost"
                icon="repeat"
                class="nbp__random"
                data-picture-random
                onClick={shuffle}
              >
                {state().id === "dice" ? t("bots.new.roll") : t("bot.picture.random")}
              </Button>
            </Show>
            <button
              type="button"
              class="nbp__undo"
              data-picture-undo
              aria-label={t("bot.picture.undo")}
              disabled={!canUndo()}
              onClick={undo}
            >
              <svg class="nbp__undo-icon" viewBox="0 0 24 24" aria-hidden="true">
                <path d="M9 5 4 10l5 5M4 10h10a6 6 0 0 1 6 6v2" />
              </svg>
            </button>
          </div>
        </div>

        <div class="nbp__detail" data-trait={activePanel()}>
          <Show when={state().id} keyed>
            <Show
              when={activePanel() === "colour"}
              fallback={
                <Show
                  when={activePanel() === "variant"}
                  fallback={
                    <Show
                      when={state().id === "vermilion"}
                      fallback={
                        <div class="nbp__grid">
                          <For each={LOOK_OPTIONS[state().id]}>
                            {(option) => (
                              <Show when={optionPicture(current(), option)}>
                                {(picture) => (
                                  <OptionButton
                                    option={option}
                                    label={optionLabel(current(), option, props.name)}
                                    selected={sameJson(picture(), current())}
                                    onPick={() => commit(picture())}
                                  >
                                    <BotAvatar name={props.name} picture={picture()} size="lg" />
                                  </OptionButton>
                                )}
                              </Show>
                            )}
                          </For>
                        </div>
                      }
                    >
                      <div class="nbp__vermilion">
                        <p class="bpe__vermilion-note">{t("bot.picture.vermilion.note")}</p>
                        <div class="bpe__cat-state-list">
                          <For each={VERMILION_CUES}>
                            {(cue) => {
                              const selected = () => vermilionCue()?.cue === cue;
                              return (
                                <button
                                  type="button"
                                  class={`bpe__gaze-option${selected() ? " is-selected" : ""}`}
                                  data-vermilion-preview={cue}
                                  aria-pressed={selected() ? "true" : "false"}
                                  onClick={() => playSingleVermilionCue(cue)}
                                >
                                  {t(VERMILION_CUE_LABEL_KEYS[cue])}
                                </button>
                              );
                            }}
                          </For>
                        </div>
                      </div>
                    </Show>
                  }
                >
                  <fieldset class="nbp__variants">
                    <legend class="sr-only">{t(activeLabel())}</legend>
                    <div class="nbp__grid nbp__grid--variants">
                      <For each={VARIANT_OPTIONS[state().id]}>
                        {(option) => (
                          <Show when={optionPicture(current(), option)}>
                            {(picture) => (
                              <OptionButton
                                option={option}
                                label={optionLabel(current(), option, props.name)}
                                selected={sameJson(picture(), current())}
                                onPick={() => commit(picture())}
                              >
                                <BotAvatar name={props.name} picture={picture()} size="lg" />
                              </OptionButton>
                            )}
                          </Show>
                        )}
                      </For>
                    </div>
                  </fieldset>
                </Show>
              }
            >
              <ColourPicker
                colour={pictureColour(current()) ?? "violet"}
                onPick={(colour) => {
                  const picture = current();
                  if ("colour" in picture) commit({ ...picture, colour }, true);
                }}
              />
            </Show>
          </Show>
        </div>
      </div>
    </DialogShell>
  );
}
