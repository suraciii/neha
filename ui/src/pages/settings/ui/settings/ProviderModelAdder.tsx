import { createMemo, createSignal, For, Show } from "solid-js";
import type { Provider, ProviderTestResult } from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import { ProviderTestStatus } from "@/shared/ui/ProviderConnectionTest";

// The inline Model list editor for a custom Provider. A test asks the endpoint
// for the names it serves, and the reader picks which new ones to record; a
// comma-separated field covers an endpoint that will not list them. Both paths
// submit one `provider_edit` with the chosen additions.
export default function ProviderModelAdder(props: {
  provider: Provider;
  existing: string[];
  busy: boolean;
  onTest: () => Promise<ProviderTestResult>;
  onAdd: (names: string[]) => Promise<string | null>;
  onClose: () => void;
  onNote: (note: string) => void;
}) {
  const [fetching, setFetching] = createSignal(false);
  const [tested, setTested] = createSignal<ProviderTestResult | null>(null);
  const [picked, setPicked] = createSignal<Set<string>>(new Set());
  const [manual, setManual] = createSignal("");
  const [adding, setAdding] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  const available = createMemo(() => {
    const known = new Set(props.existing);
    return (tested()?.models ?? []).filter(
      (name, index, all) => name !== "" && !known.has(name) && all.indexOf(name) === index,
    );
  });
  const manualNames = createMemo(() =>
    manual()
      .split(/[,，\s]+/)
      .map((name) => name.trim())
      .filter(
        (name, index, all) =>
          name !== "" && !props.existing.includes(name) && all.indexOf(name) === index,
      ),
  );
  const chosen = createMemo(() => {
    const names = available().filter((name) => picked().has(name));
    for (const name of manualNames()) {
      if (!names.includes(name)) names.push(name);
    }
    return names;
  });

  async function fetchModels() {
    if (props.busy || fetching()) return;
    setFetching(true);
    setError(null);
    setTested(null);
    setPicked(new Set<string>());
    const result = await props.onTest();
    setFetching(false);
    setTested(result);
    if (result.ok) {
      const known = new Set(props.existing);
      setPicked(new Set((result.models ?? []).filter((name) => !known.has(name))));
    }
  }

  function toggle(name: string, checked: boolean) {
    setPicked((current) => {
      const next = new Set(current);
      if (checked) next.add(name);
      else next.delete(name);
      return next;
    });
  }

  async function add() {
    const names = chosen();
    if (props.busy || adding() || names.length === 0) return;
    setAdding(true);
    setError(null);
    const failure = await props.onAdd(names);
    setAdding(false);
    if (failure === null) {
      props.onNote(t("settings.models.model.add.done"));
      props.onClose();
      return;
    }
    setError(failure === "" ? t("settings.models.model.add.failed") : failure);
  }

  return (
    <section class="provider-model-add" aria-label={t("settings.models.model.add.title")}>
      <div class="provider-model-add__head">
        <span class="provider-model-add__title">{t("settings.models.model.add.title")}</span>
        <button class="link-btn" type="button" onClick={props.onClose}>
          {t("common.cancel")}
        </button>
      </div>

      <div class="provider-model-add__fetch">
        <button
          class="btn btn--quiet"
          type="button"
          disabled={props.busy || fetching()}
          onClick={() => void fetchModels()}
        >
          {fetching()
            ? t("settings.models.model.add.fetching")
            : t("settings.models.model.add.fetch")}
        </button>
        <Show when={tested()}>{(result) => <ProviderTestStatus result={result()} />}</Show>
      </div>

      <Show when={tested()?.ok && available().length > 0}>
        <div class="provider-model-add__list">
          <p class="caption">
            {t("settings.models.model.add.fetched", { count: available().length })}
          </p>
          <For each={available()}>
            {(name) => (
              <label class="provider-model-add__row">
                <input
                  type="checkbox"
                  checked={picked().has(name)}
                  onChange={(event) => toggle(name, event.currentTarget.checked)}
                />
                <span class="mono">{name}</span>
              </label>
            )}
          </For>
        </div>
      </Show>
      <Show when={tested()?.ok && available().length === 0}>
        <p class="caption">{t("settings.models.model.add.empty")}</p>
      </Show>

      <label class="field">
        <span class="field__label">{t("settings.models.model.add.manual")}</span>
        <input
          class="input mono"
          name={`provider_add_models_${props.provider.id}`}
          type="text"
          autocomplete="off"
          value={manual()}
          onInput={(event) => setManual(event.currentTarget.value)}
        />
        <span class="field__hint">{t("settings.models.preview.manualHint")}</span>
      </label>

      <Show when={error()}>
        <p class="field__error" role="alert">
          {error()}
        </p>
      </Show>

      <div class="provider-model-add__actions">
        <button class="btn btn--quiet" type="button" onClick={props.onClose}>
          {t("common.cancel")}
        </button>
        <button
          class="btn btn--primary"
          type="button"
          disabled={props.busy || adding() || chosen().length === 0}
          onClick={() => void add()}
        >
          <Icon name="plus" size="sm" />
          {adding() ? t("common.working") : t("settings.models.model.add.submit")}
        </button>
      </div>
    </section>
  );
}
