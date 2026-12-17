// One Models destination for Space and Personal Providers. A Space with
// personal access keeps the two lists apart with a scope switch; every other
// Space sees the Space workbench alone.
import { createEffect, createSignal, Show } from "solid-js";
import type { Provider } from "@/shared/api";
import { t } from "@/shared/i18n";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import ModelSection, { type ModelSectionProps } from "./ModelSection";
import type { SettingsSectionHead } from "./SettingsDialog";
import PersonalModelsSection from "./settings/PersonalModelsSection";

// Whether a Member has a Personal Models scope to manage: they already hold
// Personal Providers, or the Space lets Members connect their own. The usage
// page asks the same question before it offers a soft link here, so both read
// one rule rather than duplicating it.
export function personalModelsAvailable(
  providers: Provider[],
  allowPersonalProviders: boolean,
  memberCount: number,
): boolean {
  return (
    providers.some((provider) => provider.scope === "personal") ||
    (allowPersonalProviders && memberCount > 1)
  );
}

export default function ModelWorkbench(props: {
  model: ModelSectionProps;
  /** Declares the current scope's Add Provider action in the Settings head. */
  onHead?: (head: SettingsSectionHead | null) => void;
  allowPersonalProviders: boolean;
  memberCount: number;
  // Read separately from the workbench's static model props so a connect's
  // answer and a refusal reach the form on the same tick.
  lastProviderDefault?: string | null;
  failure?: string | null;
  // A legacy "Personal Models" anchor landed on this workbench with that scope
  // already selected; a current route passes nothing.
  initialScope?: "space" | "personal";
}) {
  const hasPersonal = () => props.model.providers.some((provider) => provider.scope === "personal");
  const personalAvailable = () =>
    personalModelsAvailable(props.model.providers, props.allowPersonalProviders, props.memberCount);
  const [scope, setScope] = createSignal<"space" | "personal">(
    props.initialScope === "personal" && personalAvailable()
      ? "personal"
      : hasPersonal() && !props.model.providers.some((provider) => provider.scope !== "personal")
        ? "personal"
        : "space",
  );
  const shownScope = () => (personalAvailable() ? scope() : "space");
  // A legacy Personal anchor can arrive before the Providers and Members it
  // needs. Apply it once they arrive, unless the reader has already chosen.
  let initialApplied = false;
  createEffect(
    () => ({ scope: props.initialScope, available: personalAvailable() }),
    (state) => {
      if (initialApplied || state.scope !== "personal" || !state.available) return;
      initialApplied = true;
      setScope("personal");
    },
  );
  // Leaving the Space list drops an armed removal, exactly as changing the
  // old navigation section did. The Personal list is remounted instead.
  const chooseScope = (next: "space" | "personal") => {
    initialApplied = true;
    if (next !== "space") props.model.state.setArmedRemove(null);
    setScope(next);
  };

  return (
    // The Settings pane already names the section it shows; the workbench is
    // its content, so it never nests a second "Models" section.
    <div class="settings-section settings-models">
      <div class="model-head">
        <h2 class="settings-section__title">{t("settings.section.models")}</h2>
      </div>
      <Show when={personalAvailable()}>
        <SegmentedControl
          label={t("settings.models.scope")}
          value={shownScope()}
          onChange={chooseScope}
          items={[
            { value: "space", label: t("settings.models.scope.space") },
            { value: "personal", label: t("settings.models.scope.personal") },
          ]}
        />
        {/* Personal Providers carry a privacy promise the label cannot state;
            the Space scope is self-explanatory. */}
        <Show when={shownScope() === "personal"}>
          <p class="settings-section__meta">{t("settings.personalModels.hint")}</p>
        </Show>
      </Show>

      <Show when={shownScope() === "space"}>
        <ModelSection
          state={props.model.state}
          onHead={props.onHead}
          providers={props.model.providers}
          models={props.model.models}
          vendors={props.model.vendors}
          catalog={props.model.catalog}
          catalogLoadStatus={props.model.catalogLoadStatus}
          providersStatus={props.model.providersStatus}
          deploymentCredit={props.model.deploymentCredit}
          defaultThinking={props.model.defaultThinking}
          lastProviderDefault={props.lastProviderDefault}
          failure={props.failure}
          admin={props.model.admin}
          busy={props.model.busy}
          onCatalog={props.model.onCatalog}
          onRefreshCatalog={props.model.onRefreshCatalog}
          onRefreshProviders={props.model.onRefreshProviders}
          onNote={props.model.onNote}
          onConnect={props.model.onConnect}
          onProvider={props.model.onProvider}
          onProviderEdit={props.model.onProviderEdit}
          onRefresh={props.model.onRefresh}
          onTest={props.model.onTest}
          onAddModels={props.model.onAddModels}
          onRemoveModel={props.model.onRemoveModel}
          onSetModelsEnabled={props.model.onSetModelsEnabled}
          onRemove={props.model.onRemove}
          onDefault={props.model.onDefault}
          onSet={props.model.onSet}
          onReset={props.model.onReset}
          onPreviewCatalog={props.model.onPreviewCatalog}
          onPreviewProvider={props.model.onPreviewProvider}
          onTestProvider={props.model.onTestProvider}
          embedded
        />
      </Show>
      <Show when={shownScope() === "personal"}>
        <PersonalModelsSection
          shown
          embedded
          onHead={props.onHead}
          providers={props.model.providers}
          models={props.model.models}
          vendors={props.model.vendors}
          providersStatus={props.model.providersStatus}
          allowPersonalProviders={props.allowPersonalProviders}
          busy={props.model.busy}
          failure={props.failure}
          onRefreshProviders={props.model.onRefreshProviders}
          onConnect={props.model.onConnect}
          onProvider={props.model.onProvider}
          onRefresh={props.model.onRefresh}
          onTest={props.model.onTest}
          onAddModels={props.model.onAddModels}
          onRemoveModel={props.model.onRemoveModel}
          onSetModelsEnabled={props.model.onSetModelsEnabled}
          onEdit={props.model.onProviderEdit ?? (async () => false)}
          onRemove={props.model.onRemove}
          onSet={props.model.onSet}
          onReset={props.model.onReset}
          onPreviewCatalog={props.model.onPreviewCatalog}
          onPreviewProvider={props.model.onPreviewProvider}
          onTestProvider={props.model.onTestProvider}
        />
      </Show>
    </div>
  );
}
