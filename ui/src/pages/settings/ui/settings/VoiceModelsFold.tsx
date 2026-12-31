// The Voice setting: one quiet row that names the speech Models this device
// dictates and reads replies aloud with, and the dialog that changes them.
// The row stays folded, so Models remains a list of Providers first; the read
// happens when the row appears, and a failed read never blocks the page.
// A role with no candidate is explained from the Providers and Models the page
// already holds, and offers the way back to the Provider it needs.

import { createEffect, createMemo, createSignal, For, onCleanup, Show, untrack } from "solid-js";
import type { Model, Provider, VoiceConfig, VoiceModelOption } from "@/shared/api";
import {
  dictationVoiceChoice,
  setDictationVoiceChoice,
  setSpeechVoiceChoice,
  setVoiceMicDeviceId,
  speechVoiceChoice,
  type VoiceModelChoice,
  voiceMicDeviceId,
} from "@/shared/dictation";
import { t } from "@/shared/i18n";
import { modelEnabled, providerEnabled, safeProviderName } from "@/shared/lib/models";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import { Select } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import { LoadingState } from "@/shared/ui/Spinner";
import {
  currentSpeakId,
  listMicrophones,
  loadVoiceConfig,
  type MicrophoneDevice,
  type SpeakState,
  speakText,
  stopSpeak,
  watchMicrophones,
} from "@/shared/voice";
import { createModelDialogState } from "./sectionState";
import "./VoiceModelsFold.css";

// The select's own sentinel for "no override", separate from every Model value.
const AUTO = "auto";
// The one playback id the settings sample uses, so closing the dialog or
// leaving the page stops the sample and never a Message reading.
const PREVIEW_ID = "settings-preview";

type Role = "transcribe" | "synthesize";

// One option value for a candidate, so a Provider and Model pair never
// collides with another pair or with the sentinel.
function optionValue(model: VoiceModelOption): string {
  return JSON.stringify([model.provider_id, model.model_id]);
}

function matches(model: VoiceModelOption, choice: VoiceModelChoice): boolean {
  return model.provider_id === choice.providerId && model.model_id === choice.modelId;
}

function matchesAny(models: readonly VoiceModelOption[], choice: VoiceModelChoice): boolean {
  return models.some((model) => matches(model, choice));
}

export interface VoiceModelsFoldProps {
  dialog?: ReturnType<typeof createModelDialogState>;
  // The Models page's own records, used only to explain an unavailable role
  // and point at the Provider that owns it. Candidates always come from the
  // voice read, never from this list.
  providers?: Provider[];
  models?: Model[];
  // Add a Provider that can speak, or reveal the one that already does.
  onAddProvider?: () => void;
  onShowProvider?: (id: string) => void;
  // Bumped by the page after the add form returns, so the dialog reopens with
  // the new Provider in place. The first value never opens it.
  reopen?: number;
}

interface Missing {
  text: string;
  label?: string;
  action?: () => void;
}

export default function VoiceModelsFold(props: VoiceModelsFoldProps) {
  const { open, setOpen } = untrack(() => props.dialog) ?? createModelDialogState();
  const [status, setStatus] = createSignal<"idle" | "loading" | "ready" | "error">("idle");
  const [config, setConfig] = createSignal<VoiceConfig | null>(null);
  const [choice, setChoice] = createSignal<VoiceModelChoice | null>(dictationVoiceChoice());
  const [speechChoice, setSpeechChoice] = createSignal<VoiceModelChoice | null>(
    speechVoiceChoice(),
  );
  const [preview, setPreview] = createSignal<SpeakState | null>(null);
  const [microphones, setMicrophones] = createSignal<MicrophoneDevice[]>([]);
  const [micChoice, setMicChoice] = createSignal<string | null>(voiceMicDeviceId());
  const stopMicrophoneWatch = watchMicrophones(setMicrophones);
  let generation = 0;
  let previewVisit = 0;

  function stopPreviewIfCurrent() {
    if (currentSpeakId() === PREVIEW_ID) {
      previewVisit += 1;
      setPreview({ status: "stopped" });
      stopSpeak();
    }
  }

  onCleanup(() => {
    stopMicrophoneWatch();
    generation += 1;
    previewVisit += 1;
    if (currentSpeakId() === PREVIEW_ID) stopSpeak();
  });

  createEffect(
    () => open(),
    (isOpen) => {
      if (!isOpen) return;
      let cancelled = false;
      void listMicrophones()
        .then((devices) => {
          if (!cancelled) setMicrophones(devices);
        })
        .catch(() => undefined);
      return () => {
        cancelled = true;
      };
    },
  );

  const selectedMicValue = () => {
    const saved = micChoice();
    return saved !== null && microphones().some((device) => device.deviceId === saved) ? saved : "";
  };

  function chooseMicrophone(value: string) {
    const next = value === "" ? null : value;
    setVoiceMicDeviceId(next);
    setMicChoice(next);
  }

  const dictationModels = () => config()?.models ?? [];
  const speechModels = () => config()?.tts?.models ?? [];
  const realtimeAuto = () => config()?.realtime?.auto ?? null;

  const chosenDictation = createMemo(() => {
    const saved = choice();
    return saved === null
      ? null
      : (dictationModels().find((entry) => matches(entry, saved)) ?? null);
  });
  const chosenSpeech = createMemo(() => {
    const saved = speechChoice();
    return saved === null ? null : (speechModels().find((entry) => matches(entry, saved)) ?? null);
  });

  // A preference saved against a Model the reader can no longer use falls back
  // to automatic selection and is cleared, so no stale override lingers.
  function reconcile(result: VoiceConfig) {
    const saved = choice();
    if (saved !== null && !matchesAny(result.models, saved)) {
      setDictationVoiceChoice(null);
      setChoice(null);
    }
    const spoken = speechChoice();
    if (spoken !== null && !matchesAny(result.tts?.models ?? [], spoken)) {
      setSpeechVoiceChoice(null);
      setSpeechChoice(null);
    }
  }

  async function load(force = false) {
    const current = ++generation;
    setStatus("loading");
    try {
      const result = await loadVoiceConfig({ force });
      if (current !== generation) return;
      setConfig(result);
      reconcile(result);
      setStatus("ready");
    } catch {
      if (current !== generation) return;
      setStatus("error");
    }
  }

  // Only the speech Models and the Providers that own them decide the voice
  // answer. Their own names and enabled state are the whole fingerprint, so a
  // Chat Model's switch never asks the voice routes anything.
  const speechRoles = createMemo(() =>
    (props.models ?? []).filter((model) => Boolean(model.speech || model.realtime)),
  );
  const registry = createMemo(() => {
    const owners = new Set(speechRoles().map((model) => model.provider));
    return [
      ...speechRoles().map(
        (model) =>
          `${model.id}:${model.speech ?? ""}:${model.realtime ?? ""}:${modelEnabled(model) ? "on" : "off"}`,
      ),
      ...(props.providers ?? [])
        .filter((provider) => owners.has(provider.id))
        .map(
          (provider) =>
            `${provider.id}:${displayProvider(provider.name ?? provider.vendor ?? "")}:${
              providerEnabled(provider) ? "on" : "off"
            }`,
        ),
    ].join("|");
  });
  createEffect(
    () => registry(),
    (now, previous) => {
      // The first read only happens when the page already holds a speech
      // Model; a Models list with none leaves the voice routes alone until the
      // reader opens the dialog.
      if (previous === undefined) {
        if (now !== "") void load(true);
        return;
      }
      if (now === previous) return;
      void load(true);
    },
  );
  createEffect(
    () => props.reopen,
    (visit, previous) => {
      if (previous === undefined || visit === previous) return;
      setOpen(true);
      void load(true);
    },
  );

  function close() {
    setOpen(false);
    stopPreviewIfCurrent();
  }

  function scopeLabel(scope: VoiceModelOption["provider_scope"]): string {
    switch (scope) {
      case "personal":
        return t("settings.voice.scope.personal");
      case "deployment":
        return t("settings.voice.scope.deployment");
      default:
        return t("settings.voice.scope.space");
    }
  }

  function optionLabel(model: VoiceModelOption): string {
    const base = t("settings.voice.option", {
      provider: displayProvider(model.provider_name),
      model: model.display_name,
      scope: scopeLabel(model.provider_scope),
    });
    return model.streaming_only === true ? `${base} · ${t("settings.voice.streamingOnly")}` : base;
  }

  // A Provider label never repeats a stored address, query, or identifier.
  function displayProvider(name: string): string {
    return safeProviderName(name) || t("settings.voice.providerUnknown");
  }

  function candidateOf(role: Role): VoiceModelOption[] {
    return role === "transcribe" ? dictationModels() : speechModels();
  }

  function chosenOf(role: Role): VoiceModelOption | null {
    return role === "transcribe" ? chosenDictation() : chosenSpeech();
  }

  function autoOf(role: Role): VoiceModelOption | null {
    return role === "transcribe" ? (config()?.auto ?? null) : (config()?.tts?.auto ?? null);
  }

  function selectValue(role: Role): string {
    const chosen = chosenOf(role);
    return chosen ? optionValue(chosen) : AUTO;
  }

  function choose(role: Role, value: string) {
    if (role === "synthesize") stopPreviewIfCurrent();
    const store = role === "transcribe" ? setDictationVoiceChoice : setSpeechVoiceChoice;
    const update = role === "transcribe" ? setChoice : setSpeechChoice;
    if (value === AUTO) {
      store(null);
      update(null);
      return;
    }
    const model = candidateOf(role).find((entry) => optionValue(entry) === value);
    if (!model) {
      store(null);
      update(null);
      return;
    }
    const next = { providerId: model.provider_id, modelId: model.model_id };
    store(next);
    update(next);
  }

  // The speech Models and the Providers that own them, as the Models page
  // already knows them. This only classifies why a role offers no candidate;
  // it never adds one.
  function speechModelsOf(role: Role): Model[] {
    return (props.models ?? []).filter((model) => model.speech === role);
  }

  function ownersOf(role: Role): Provider[] {
    const owners = new Set(speechModelsOf(role).map((model) => model.provider));
    return (props.providers ?? []).filter((provider) => owners.has(provider.id));
  }

  function reveal(provider: string) {
    setOpen(false);
    stopPreviewIfCurrent();
    props.onShowProvider?.(provider);
  }

  function addProvider() {
    setOpen(false);
    stopPreviewIfCurrent();
    props.onAddProvider?.();
  }

  function missing(role: Role): Missing {
    const owners = ownersOf(role);
    const owner = owners.find(providerEnabled) ?? owners[0];
    const available = speechModelsOf(role).some(
      (model) =>
        modelEnabled(model) &&
        owners.some((source) => source.id === model.provider && providerEnabled(source)),
    );
    if (!owner || available) {
      // The other role can already be working, or the protocol can list a
      // streaming-only Model that is not a dictation candidate.
      const text = noSources()
        ? t("settings.voice.none")
        : t(role === "transcribe" ? "settings.voice.guide" : "settings.voice.guideTts");
      return props.onAddProvider
        ? { text, label: t("settings.voice.add"), action: addProvider }
        : { text };
    }
    const text = t(
      !providerEnabled(owner)
        ? "settings.voice.paused"
        : role === "transcribe"
          ? "settings.voice.off"
          : "settings.voice.offTts",
      {
        provider: displayProvider(owner.name ?? owner.vendor ?? ""),
      },
    );
    return props.onShowProvider
      ? { text, label: t("settings.voice.manage"), action: () => reveal(owner.id) }
      : { text };
  }

  const summary = createMemo(() => {
    const result = config();
    const picked = [chosenDictation()?.display_name, chosenSpeech()?.display_name].filter(
      (name): name is string => name !== undefined,
    );
    if (picked.length > 0) return picked.join(" · ");
    if (result === null) {
      return choice() === null && speechChoice() === null
        ? t("settings.voice.auto")
        : t("settings.voice.selected");
    }
    const actual = [
      chosenDictation() ?? result.auto,
      chosenSpeech() ?? result.tts?.auto,
      result.realtime?.auto ?? null,
    ].filter((model): model is NonNullable<typeof model> => model !== null && model !== undefined);
    if (actual.length === 0) return t("settings.voice.unavailable");
    const providers = [...new Set(actual.map((model) => displayProvider(model.provider_name)))];
    return t("settings.voice.rowAuto", { provider: providers.join(", ") });
  });

  function previewStatus(): "idle" | "loading" | "playing" | "failed" {
    const state = preview();
    if (state === null) return "idle";
    if (state.status === "loading") return "loading";
    if (state.status === "playing") {
      return currentSpeakId() === PREVIEW_ID ? "playing" : "idle";
    }
    if (state.status === "failed") return "failed";
    return "idle";
  }

  function previewLabel(): string {
    switch (previewStatus()) {
      case "loading":
        return t("settings.voice.previewLoading");
      case "playing":
        return t("settings.voice.previewStop");
      default:
        return t("settings.voice.preview");
    }
  }

  function togglePreview() {
    const state = previewStatus();
    if (state === "loading") return;
    if (state === "playing") {
      stopPreviewIfCurrent();
      return;
    }
    const visit = ++previewVisit;
    setPreview({ status: "loading" });
    speakText({
      id: PREVIEW_ID,
      text: t("settings.voice.previewText"),
      onState: (next) => {
        if (visit !== previewVisit) return;
        setPreview(next);
      },
    });
  }

  function unavailable(role: Role) {
    const reason = createMemo(() => missing(role));
    return (
      <div class="voice-models__missing">
        <p class="field__hint">{reason().text}</p>
        <Show when={reason().action}>
          <Button variant="quiet" size="sm" onClick={() => reason().action?.()}>
            {reason().label}
          </Button>
        </Show>
      </div>
    );
  }

  const noSources = () =>
    !dictationModels().length &&
    !speechModels().length &&
    !speechRoles().length &&
    !config()?.realtime?.models?.length &&
    realtimeAuto() === null;

  function roleBlock(role: Role) {
    const label = t(
      role === "transcribe" ? "settings.voice.dictation" : "settings.voice.readAloud",
    );
    const candidates = () => candidateOf(role);
    const actual = () => chosenOf(role) ?? autoOf(role);
    const automatic = () => !chosenOf(role) && autoOf(role);
    const hintId = `voice-auto-${role}`;
    return (
      <div class="voice-models__field" data-voice-role={role}>
        <p class="voice-models__role">
          <Icon name={role === "transcribe" ? "mic" : "volume"} size="sm" />
          {label}
        </p>
        <Show when={candidates().length > 0} fallback={unavailable(role)}>
          <div class="voice-models__picker">
            <Show when={actual()}>
              {(model) => (
                <div class="voice-models__identity" aria-hidden="true">
                  <span>
                    <strong>{model().display_name}</strong>
                    {displayProvider(model().provider_name)}
                    <Show when={model().streaming_only === true}>
                      <Badge tone="subtle" class="voice-models__tag">
                        {t("settings.voice.streamingOnly")}
                      </Badge>
                    </Show>
                  </span>
                  <Show when={automatic()}>{t("settings.voice.auto")}</Show>
                  <Icon name="chevron-down" size="sm" />
                </div>
              )}
            </Show>
            <Show when={automatic()}>
              {(model) => (
                <span id={hintId} class="sr-only">
                  {t("settings.voice.autoCurrent", {
                    provider: displayProvider(model().provider_name),
                    model: model().display_name,
                  })}
                </span>
              )}
            </Show>
            <Select
              name={role === "transcribe" ? "dictation_voice_model" : "speech_voice_model"}
              ariaLabel={label}
              ariaDescribedBy={automatic() ? hintId : undefined}
              value={selectValue(role)}
              onChange={(event) => choose(role, event.currentTarget.value)}
            >
              <option value={AUTO} selected={selectValue(role) === AUTO}>
                {t("settings.voice.autoOption")}
              </option>
              <For each={candidates()}>
                {(model) => (
                  <option
                    value={optionValue(model)}
                    selected={selectValue(role) === optionValue(model)}
                  >
                    {optionLabel(model)}
                  </option>
                )}
              </For>
            </Select>
          </div>
          <Show when={role === "synthesize"}>
            <div class="voice-models__preview">
              <Button
                variant="quiet"
                size="sm"
                icon={previewStatus() === "playing" ? "stop" : "play"}
                loading={previewStatus() === "loading"}
                disabled={previewStatus() === "loading"}
                onClick={togglePreview}
              >
                {previewLabel()}
              </Button>
              <Show when={previewStatus() === "failed"}>
                <p class="field__hint" role="status" aria-live="polite">
                  {t("settings.voice.previewFailed")}
                </p>
              </Show>
            </div>
          </Show>
        </Show>
      </div>
    );
  }

  return (
    <div class="settings-group voice-models">
      <button
        type="button"
        class="voice-models__row"
        aria-haspopup="dialog"
        aria-expanded={open() ? "true" : "false"}
        onClick={() => {
          setOpen(true);
          // A page with no speech Model never made the row read the voice
          // routes, so opening the dialog is what asks them the first time. An
          // answer already in hand, or a failure the dialog shows with its own
          // Try again, is never read a second time on the same press.
          if (status() === "idle") void load();
        }}
      >
        <span class="voice-models__mark" aria-hidden="true">
          <Icon name="voice" size="sm" />
        </span>
        <span class="voice-models__label">{t("settings.voice.title")}</span>
        <span class="voice-models__scope">{t("settings.voice.device")}</span>
        <span class="voice-models__value">{summary()}</span>
        <Icon name="chevron-right" size="sm" class="voice-models__chevron" />
      </button>
      <Show when={open()}>
        <DialogShell
          size="sm"
          title={t("settings.voice.title")}
          closeLabel={t("common.close")}
          class="voice-models__dialog"
          onClose={close}
        >
          <div class="voice-models__body">
            <Show when={status() === "error"}>
              <Banner
                tone="error"
                retryLabel={t("common.retry")}
                retryDisabled={status() === "loading"}
                onRetry={() => void load()}
              >
                {t("settings.voice.loadFailed")}
              </Banner>
            </Show>
            <Show
              when={config()}
              fallback={
                <Show when={status() !== "error"}>
                  <LoadingState class="rows__empty" label={t("common.loading")} />
                </Show>
              }
            >
              <Show when={!noSources()} fallback={unavailable("transcribe")}>
                <div class="voice-models__fields">
                  {roleBlock("transcribe")}
                  {roleBlock("synthesize")}
                  <Show when={realtimeAuto()}>
                    {(model) => (
                      <div class="voice-models__field" data-voice-role="realtime">
                        <p class="voice-models__role">
                          <Icon name="voice" size="sm" />
                          {t("settings.voice.realtime")}
                        </p>
                        <div class="voice-models__realtime">
                          <span>
                            <strong>{model().display_name}</strong>
                            {displayProvider(model().provider_name)}
                          </span>
                          <span class="voice-models__tag">{t("settings.voice.realtimeTag")}</span>
                        </div>
                        <p class="field__hint">{t("settings.voice.realtimeHint")}</p>
                      </div>
                    )}
                  </Show>
                </div>
              </Show>
            </Show>
            <Show when={microphones().length > 1}>
              <div class="voice-models__fields">
                <div class="voice-models__field" data-voice-role="microphone">
                  <p class="voice-models__role">
                    <Icon name="mic" size="sm" />
                    {t("settings.voice.microphone")}
                  </p>
                  <div class="voice-models__picker">
                    <Select
                      name="voice_microphone"
                      ariaLabel={t("settings.voice.microphone")}
                      ariaDescribedBy="voice-microphone-hint"
                      value={selectedMicValue()}
                      onChange={(event) => chooseMicrophone(event.currentTarget.value)}
                    >
                      <option value="" selected={selectedMicValue() === ""}>
                        {t("settings.voice.microphoneDefault")}
                      </option>
                      <For each={microphones()}>
                        {(device) => (
                          <option
                            value={device.deviceId}
                            selected={selectedMicValue() === device.deviceId}
                          >
                            {device.label}
                          </option>
                        )}
                      </For>
                    </Select>
                  </div>
                  <p class="field__hint" id="voice-microphone-hint">
                    {t("settings.voice.microphoneHint")}
                  </p>
                </div>
              </div>
            </Show>
          </div>
        </DialogShell>
      </Show>
    </div>
  );
}
