// One Models destination for Space and Personal Providers. A Space with
// personal access keeps the two lists apart with a scope switch; every other
// Space sees the Space workbench alone.
import { createSignal, Show } from "solid-js";
import { t } from "@/shared/i18n";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import ModelSection, { type ModelSectionProps } from "./ModelSection";
import PersonalModelsSection from "./settings/PersonalModelsSection";

export default function ModelWorkbench(props: {
  model: ModelSectionProps;
  allowPersonalProviders: boolean;
  memberCount: number;
}) {
  const hasPersonal = () => props.model.providers.some((provider) => provider.scope === "personal");
  const personalAvailable = () =>
    hasPersonal() || (props.allowPersonalProviders && props.memberCount > 1);
  const [scope, setScope] = createSignal<"space" | "personal">(
    hasPersonal() && !props.model.providers.some((provider) => provider.scope !== "personal")
      ? "personal"
      : "space",
  );
  const shownScope = () => (personalAvailable() ? scope() : "space");
  // Leaving the Space list drops an armed removal, exactly as changing the
  // old navigation section did. The Personal list is remounted instead.
  const chooseScope = (next: "space" | "personal") => {
    if (next !== "space") props.model.state.setArmedRemove(null);
    setScope(next);
  };

  return (
    <section class="settings-section settings-models" aria-label={t("settings.section.models")}>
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
          onReplaceKey={props.model.onReplaceKey}
          onRemove={props.model.onRemove}
          onDefault={props.model.onDefault}
          onSet={props.model.onSet}
          onReset={props.model.onReset}
          onPreviewCatalog={props.model.onPreviewCatalog}
          onPreviewProvider={props.model.onPreviewProvider}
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
          onRefreshProviders={props.model.onRefreshProviders}
          onConnect={props.model.onConnect}
          onProvider={props.model.onProvider}
          onRefresh={props.model.onRefresh}
          onReplaceKey={props.model.onReplaceKey}
          onEdit={props.model.onProviderEdit ?? (async () => false)}
          onRemove={props.model.onRemove}
          onSet={props.model.onSet}
          onReset={props.model.onReset}
          onPreviewCatalog={props.model.onPreviewCatalog}
          onPreviewProvider={props.model.onPreviewProvider}
        />
      </Show>
    </section>
  );
}
