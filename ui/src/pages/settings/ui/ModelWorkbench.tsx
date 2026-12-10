// One Models destination for Space and Personal Providers. A Space with
// personal access keeps the two lists apart with a scope switch; every other
// Space sees the Space workbench alone.
import { createEffect, createSignal, Show } from "solid-js";
import { t } from "@/shared/i18n";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import ModelSection, { type ModelSectionProps } from "./ModelSection";
import PersonalModelsSection from "./settings/PersonalModelsSection";

export default function ModelWorkbench(props: {
  model: ModelSectionProps;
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
    hasPersonal() || (props.allowPersonalProviders && props.memberCount > 1);
  const [scope, setScope] = createSignal<"space" | "personal">(
    props.initialScope === "personal" &&
      (hasPersonal() || (props.allowPersonalProviders && props.memberCount > 1))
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
      </Show>

      <Show when={shownScope() === "space"}>
        <ModelSection
          state={props.model.state}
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
          onReplaceKey={props.model.onReplaceKey}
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
          onReplaceKey={props.model.onReplaceKey}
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
