// The voice Model picker: device-level preferences for which speech-to-text
// Model dictation uses and which speech synthesis Model reads replies aloud.
// It stays folded to the current choices, so the Models page remains a list of
// Providers first; the read happens when the reader first opens it, and no
// failure blocks the rest of the page.
import { createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import { api, type VoiceConfig, type VoiceModelOption } from "@/shared/api";
import {
  currentSpeakId,
  dictationVoiceChoice,
  type SpeakState,
  setDictationVoiceChoice,
  setSpeechVoiceChoice,
  speakText,
  speechVoiceChoice,
  stopSpeak,
} from "@/shared/audio";
import { t } from "@/shared/i18n";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Disclosure from "@/shared/ui/Disclosure";
import { Field, Select } from "@/shared/ui/Field";
import IconButton from "@/shared/ui/IconButton";
import { LoadingState } from "@/shared/ui/Spinner";
import "./SettingsGroup.css";

// The select's own sentinel for "no override", separate from every Model value.
const AUTO = "auto";
// The one playback id the settings sample uses, so closing the fold or leaving
// the page stops the sample and never a Message reading.
const PREVIEW_ID = "settings-preview";

type VoiceChoice = { providerId: string; modelId: string };

// One option value for a candidate, so a Provider and Model pair never
// collides with another pair or with the sentinel.
function optionValue(model: VoiceModelOption): string {
  return JSON.stringify([model.provider_id, model.model_id]);
}

function matches(model: VoiceModelOption, choice: VoiceChoice): boolean {
  return model.provider_id === choice.providerId && model.model_id === choice.modelId;
}

function matchesAny(models: readonly VoiceModelOption[], choice: VoiceChoice): boolean {
  return models.some((model) => matches(model, choice));
}

export default function VoiceModelsFold() {
  const [open, setOpen] = createSignal(false);
  const [status, setStatus] = createSignal<"idle" | "loading" | "ready" | "error">("idle");
  const [config, setConfig] = createSignal<VoiceConfig | null>(null);
  const [choice, setChoice] = createSignal<VoiceChoice | null>(dictationVoiceChoice());
  const [speechChoice, setSpeechChoice] = createSignal<VoiceChoice | null>(speechVoiceChoice());
  const [preview, setPreview] = createSignal<SpeakState | null>(null);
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
    generation += 1;
    previewVisit += 1;
    if (currentSpeakId() === PREVIEW_ID) stopSpeak();
  });

  const selectedModel = createMemo<VoiceModelOption | null>(() => {
    const result = config();
    const chosen = choice();
    if (!result || !chosen) return null;
    return result.models.find((model) => matches(model, chosen)) ?? null;
  });

  const speechModels = () => config()?.tts?.models ?? [];
  const speechSelectedModel = createMemo<VoiceModelOption | null>(() => {
    const chosen = speechChoice();
    if (!chosen) return null;
    return speechModels().find((model) => matches(model, chosen)) ?? null;
  });

  // A preference saved against a Model the reader can no longer use falls back
  // to automatic selection and is cleared, so no stale override lingers.
  function reconcile(result: VoiceConfig) {
    const chosen = choice();
    if (chosen !== null && !matchesAny(result.models, chosen)) {
      setDictationVoiceChoice(null);
      setChoice(null);
    }
    const speech = speechChoice();
    if (speech !== null && !matchesAny(result.tts?.models ?? [], speech)) {
      setSpeechVoiceChoice(null);
      setSpeechChoice(null);
    }
  }

  async function load() {
    const current = ++generation;
    setStatus("loading");
    try {
      const result = await api.voiceConfig();
      if (current !== generation) return;
      setConfig(result);
      reconcile(result);
      setStatus("ready");
    } catch {
      if (current !== generation) return;
      setStatus("error");
    }
  }

  function toggle(next: boolean) {
    setOpen(next);
    if (!next) stopPreviewIfCurrent();
    if (next && status() === "idle") void load();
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
    return t("settings.voice.option", {
      provider: model.provider_name,
      model: model.display_name,
      scope: scopeLabel(model.provider_scope),
    });
  }

  function autoHint(result: VoiceConfig): string {
    const auto = result.auto;
    if (!auto) return t("settings.voice.guide");
    return t("settings.voice.autoCurrent", {
      provider: auto.provider_name,
      model: auto.display_name,
    });
  }

  function ttsAutoHint(tts: NonNullable<VoiceConfig["tts"]>): string {
    const auto = tts.auto;
    if (!auto) return t("settings.voice.guideTts");
    return t("settings.voice.autoCurrent", {
      provider: auto.provider_name,
      model: auto.display_name,
    });
  }

  function sttSummary(result: VoiceConfig | null): string {
    if (!result) {
      return choice() ? t("settings.voice.selected") : t("settings.voice.auto");
    }
    if (!result.available || result.models.length === 0) {
      return t("settings.voice.unavailable");
    }
    const selected = selectedModel();
    if (selected) return selected.display_name;
    if (result.auto) {
      return t("settings.voice.autoWith", {
        provider: result.auto.provider_name,
        model: result.auto.display_name,
      });
    }
    return t("settings.voice.auto");
  }

  function ttsSummary(result: VoiceConfig | null): string {
    if (!result) {
      return speechChoice() ? t("settings.voice.selected") : t("settings.voice.auto");
    }
    const tts = result.tts;
    if (tts === undefined || !tts.available || tts.models.length === 0) {
      return t("settings.voice.unavailable");
    }
    const selected = speechSelectedModel();
    if (selected) return selected.display_name;
    if (tts.auto) {
      return t("settings.voice.autoWith", {
        provider: tts.auto.provider_name,
        model: tts.auto.display_name,
      });
    }
    return t("settings.voice.auto");
  }

  const summary = createMemo(() => {
    const result = config();
    if (result === null && choice() === null && speechChoice() === null) {
      return t("settings.voice.auto");
    }
    return `${sttSummary(result)} · ${ttsSummary(result)}`;
  });

  const selectValue = () => {
    const selected = selectedModel();
    return selected ? optionValue(selected) : AUTO;
  };

  const speechSelectValue = () => {
    const selected = speechSelectedModel();
    return selected ? optionValue(selected) : AUTO;
  };

  function choose(value: string) {
    if (value === AUTO) {
      setDictationVoiceChoice(null);
      setChoice(null);
      return;
    }
    const model = config()?.models.find((entry) => optionValue(entry) === value);
    if (!model) {
      setDictationVoiceChoice(null);
      setChoice(null);
      return;
    }
    const next = { providerId: model.provider_id, modelId: model.model_id };
    setDictationVoiceChoice(next);
    setChoice(next);
  }

  function chooseSpeech(value: string) {
    if (value === AUTO) {
      setSpeechVoiceChoice(null);
      setSpeechChoice(null);
      return;
    }
    const model = speechModels().find((entry) => optionValue(entry) === value);
    if (!model) {
      setSpeechVoiceChoice(null);
      setSpeechChoice(null);
      return;
    }
    const next = { providerId: model.provider_id, modelId: model.model_id };
    setSpeechVoiceChoice(next);
    setSpeechChoice(next);
  }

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
    const status = previewStatus();
    if (status === "loading") return;
    if (status === "playing") {
      stopPreviewIfCurrent();
      return;
    }
    const visit = ++previewVisit;
    setPreview({ status: "loading" });
    speakText({
      id: PREVIEW_ID,
      text: t("settings.voice.previewText"),
      onState: (state) => {
        if (visit !== previewVisit) return;
        setPreview(state);
      },
    });
  }

  return (
    <Disclosure
      class="settings-fold"
      summaryClass="settings-fold__summary"
      open={open()}
      onToggle={toggle}
      summary={
        <>
          <span class="settings-fold__text">
            <span class="settings-fold__label">{t("settings.voice.title")}</span>
          </span>
          <span class="settings-fold__value">{summary()}</span>
        </>
      }
    >
      <Show when={open()}>
        <div class="voice-models__body">
          <p class="field__hint">{t("settings.voice.note")}</p>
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
          <Show when={status() === "loading" && config() === null}>
            <LoadingState class="rows__empty" label={t("common.loading")} />
          </Show>
          <Show when={config()}>
            {(result) => (
              <>
                <Show
                  when={result().available && result().models.length > 0}
                  fallback={<p class="field__hint">{t("settings.voice.guide")}</p>}
                >
                  <Field label={t("settings.voice.selectLabel")} hint={autoHint(result())}>
                    <Select
                      name="dictation_voice_model"
                      value={selectValue()}
                      onChange={(event) => choose(event.currentTarget.value)}
                    >
                      <option value={AUTO}>{t("settings.voice.autoOption")}</option>
                      <For each={result().models}>
                        {(model) => (
                          <option value={optionValue(model)}>{optionLabel(model)}</option>
                        )}
                      </For>
                    </Select>
                  </Field>
                </Show>
                <div class="voice-models__speech" data-voice-section="speech">
                  <Show
                    when={result().tts}
                    fallback={<p class="field__hint">{t("settings.voice.guideTts")}</p>}
                  >
                    {(tts) => (
                      <Show
                        when={tts().available && tts().models.length > 0}
                        fallback={<p class="field__hint">{t("settings.voice.guideTts")}</p>}
                      >
                        <Field label={t("settings.voice.ttsLabel")} hint={ttsAutoHint(tts())}>
                          <Select
                            name="speech_voice_model"
                            value={speechSelectValue()}
                            onChange={(event) => chooseSpeech(event.currentTarget.value)}
                          >
                            <option value={AUTO}>{t("settings.voice.autoOption")}</option>
                            <For each={tts().models}>
                              {(model) => (
                                <option value={optionValue(model)}>{optionLabel(model)}</option>
                              )}
                            </For>
                          </Select>
                        </Field>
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
                    )}
                  </Show>
                </div>
              </>
            )}
          </Show>
          <Show when={config() !== null}>
            <div>
              <IconButton
                icon="repeat"
                size="sm"
                label={t("settings.voice.refresh")}
                disabled={status() === "loading"}
                loading={status() === "loading"}
                onClick={() => void load()}
              />
            </div>
          </Show>
        </div>
      </Show>
    </Disclosure>
  );
}
