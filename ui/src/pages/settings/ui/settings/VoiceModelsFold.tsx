// The voice Model picker: a device-level preference for which speech-to-text
// Model dictation uses. It stays folded to the current choice, so the Models
// page remains a list of Providers first; the read happens when the reader
// first opens it, and no failure blocks the rest of the page.
import { createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import { api, type VoiceConfig, type VoiceModelOption } from "@/shared/api";
import { dictationVoiceChoice, setDictationVoiceChoice } from "@/shared/audio";
import { t } from "@/shared/i18n";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import { Field, Select } from "@/shared/ui/Field";
import { LoadingState } from "@/shared/ui/Spinner";
import Fold from "./Fold";
import "./SettingsGroup.css";

// The select's own sentinel for "no override", separate from every Model value.
const AUTO = "auto";

type VoiceChoice = { providerId: string; modelId: string };

// One option value for a candidate, so a Provider and Model pair never
// collides with another pair or with the sentinel.
function optionValue(model: VoiceModelOption): string {
  return JSON.stringify([model.provider_id, model.model_id]);
}

function matches(model: VoiceModelOption, choice: VoiceChoice): boolean {
  return model.provider_id === choice.providerId && model.model_id === choice.modelId;
}

export default function VoiceModelsFold() {
  const [open, setOpen] = createSignal(false);
  const [status, setStatus] = createSignal<"idle" | "loading" | "ready" | "error">("idle");
  const [config, setConfig] = createSignal<VoiceConfig | null>(null);
  const [choice, setChoice] = createSignal<VoiceChoice | null>(dictationVoiceChoice());
  let generation = 0;

  onCleanup(() => {
    generation += 1;
  });

  const selectedModel = createMemo<VoiceModelOption | null>(() => {
    const result = config();
    const chosen = choice();
    if (!result || !chosen) return null;
    return result.models.find((model) => matches(model, chosen)) ?? null;
  });

  // A preference saved against a Model the reader can no longer use falls back
  // to automatic selection and is cleared, so no stale override lingers.
  function reconcile(result: VoiceConfig) {
    const chosen = choice();
    if (chosen === null) return;
    if (result.models.some((model) => matches(model, chosen))) return;
    setDictationVoiceChoice(null);
    setChoice(null);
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

  function toggle() {
    const next = !open();
    setOpen(next);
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

  const summary = createMemo(() => {
    const result = config();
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
  });

  const selectValue = () => {
    const selected = selectedModel();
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

  return (
    <Fold label={t("settings.voice.title")} value={summary()} open={open()} onToggle={toggle}>
      <div class="field">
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
                    {(model) => <option value={optionValue(model)}>{optionLabel(model)}</option>}
                  </For>
                </Select>
              </Field>
            </Show>
          )}
        </Show>
        <Show when={config() !== null}>
          <div>
            <Button variant="link" disabled={status() === "loading"} onClick={() => void load()}>
              {t("settings.voice.refresh")}
            </Button>
          </div>
        </Show>
      </div>
    </Fold>
  );
}
