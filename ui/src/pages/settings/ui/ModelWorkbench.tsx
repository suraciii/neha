// One Models destination for Space and Personal Providers. A Space with
// personal access keeps the two lists apart with a scope switch; every other
// Space sees the Space workbench alone.
import { createEffect, createMemo, createSignal, Show } from "solid-js";
import type { Provider } from "@/shared/api";
import { t } from "@/shared/i18n";
import Banner from "@/shared/ui/Banner";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import SwitchRow from "@/shared/ui/SwitchRow";
import { consumeModelConfig, modelConfigRequest } from "../model/route";
import type { SettingsReadStatus } from "../model/store";
import ModelSection, { type ModelSectionProps } from "./ModelSection";
import PersonalModelsSection from "./settings/PersonalModelsSection";
import "./settings/SettingsGroup.css";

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

// Whether Members may connect their own Providers is the Space's one model
// policy for everyone. It leads the Space scope, asks before it takes that
// ability away, and only a Space with other Members has anyone to grant it to.
function PersonalProvidersPolicy(props: {
  admin: boolean;
  allowed: boolean;
  loaded: boolean;
  status: SettingsReadStatus;
  busy: boolean;
  onChange?: (value: boolean) => Promise<boolean>;
  onRefresh?: () => Promise<void>;
}) {
  const [confirming, setConfirming] = createSignal(false);
  let group: HTMLDivElement | undefined;
  const canWrite = () => props.loaded && props.status === "ready" && props.admin;
  createEffect(canWrite, (writable) => {
    if (!writable) setConfirming(false);
  });
  const switchFor = () =>
    group?.querySelector<HTMLInputElement>('[name="allow_personal_providers"]') ?? null;
  // Do not let the native thumb report a Space-wide change before confirmation.
  function askBeforeDisabling() {
    const input = switchFor();
    if (input) input.checked = true;
    setConfirming(true);
  }
  async function confirmDisable() {
    if (props.busy || !canWrite()) return;
    if (await props.onChange?.(false)) setConfirming(false);
  }
  return (
    <div class="settings-group settings-policies" ref={group}>
      <h3 class="settings-group__title">{t("settings.general.members.title")}</h3>
      <div class="rows">
        <SwitchRow
          label={t("settings.people.allowPersonalProviders")}
          name="allow_personal_providers"
          checked={props.allowed}
          status={
            props.loaded
              ? props.allowed
                ? t("settings.general.state.on")
                : t("settings.general.state.off")
              : props.status === "error"
                ? ""
                : t("common.loading")
          }
          disabled={props.busy}
          onChange={
            canWrite() && props.onChange
              ? (value) => (value ? void props.onChange?.(true) : askBeforeDisabling())
              : undefined
          }
        >
          <InlineConfirm
            armed={confirming()}
            label={t("settings.general.disablePersonal")}
            confirmLabel={t("settings.general.disablePersonal")}
            hint={t("settings.people.allowPersonalProviders.hint")}
            tone="neutral"
            hiddenTrigger
            disabled={props.busy}
            onArm={askBeforeDisabling}
            onCancel={() => setConfirming(false)}
            onConfirm={confirmDisable}
            fallback={switchFor}
          />
        </SwitchRow>
      </div>
      <Show when={props.status === "error"}>
        <Banner
          tone="error"
          retryLabel={t("common.retry")}
          onRetry={props.onRefresh ? () => void props.onRefresh?.() : undefined}
        >
          {t("settings.read.error")}
        </Banner>
      </Show>
      <Show when={props.loaded && props.status === "ready" && !props.admin}>
        <p class="panel__note">{t("settings.general.readOnly")}</p>
      </Show>
    </div>
  );
}

export default function ModelWorkbench(
  props: ModelSectionProps & {
    allowPersonalProviders: boolean;
    memberCount: number;
    // A direct link to Personal Models opens this workbench with the Personal
    // scope already selected; a current route passes nothing.
    initialScope?: "space" | "personal";
    // The Space policy read's own state, so the personal Provider switch
    // shows confirmed values and offers the Retry for a refused read.
    policiesStatus?: SettingsReadStatus;
    policiesLoaded?: boolean;
    onAllowPersonalProviders?: (value: boolean) => Promise<boolean>;
    onRefreshPolicies?: () => Promise<void>;
  },
) {
  const hasPersonal = () => props.providers.some((provider) => provider.scope === "personal");
  const personalAvailable = () =>
    personalModelsAvailable(props.providers, props.allowPersonalProviders, props.memberCount);
  const [chosenScope, setChosenScope] = createSignal<"space" | "personal" | null>(null);
  const defaultScope = createMemo<"space" | "personal">(() => {
    if (props.initialScope !== undefined) return props.initialScope;
    return hasPersonal() && !props.providers.some((provider) => provider.scope !== "personal")
      ? "personal"
      : "space";
  });
  const shownScope = () => (personalAvailable() ? (chosenScope() ?? defaultScope()) : "space");
  // Leaving the Space list drops an armed removal, exactly as changing the
  // old navigation section did. The Personal list is remounted instead.
  const chooseScope = (next: "space" | "personal") => {
    if (next !== "space") props.state.setArmedRemove(null);
    setChosenScope(next);
  };
  // When a failure link asks to configure a specific Model, switch to the
  // scope that owns it so the target section can open its configuration page.
  createEffect(
    () => [modelConfigRequest(), props.providersStatus, props.models] as const,
    ([request, status, list]) => {
      if (!request || status !== "ready") return;
      if (request.scope === "personal") {
        if (personalAvailable()) chooseScope("personal");
        else consumeModelConfig(request.seq);
        return;
      }
      if (request.scope === "space" || request.scope === "deployment") {
        chooseScope("space");
        return;
      }
      const spaceTarget =
        request.model === "__default__"
          ? list.find((entry) => entry.is_default && entry.scope !== "personal")
          : (list.find((entry) => entry.id === request.model && entry.scope !== "personal") ??
            list.find((entry) => entry.name === request.model && entry.scope !== "personal"));
      if (spaceTarget) {
        chooseScope("space");
        return;
      }
      const personalTarget =
        request.model === "__default__"
          ? undefined
          : (list.find((entry) => entry.id === request.model && entry.scope === "personal") ??
            list.find((entry) => entry.name === request.model && entry.scope === "personal"));
      if (personalTarget && personalAvailable()) {
        chooseScope("personal");
      }
    },
  );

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
        <Show when={props.memberCount > 1}>
          <PersonalProvidersPolicy
            admin={props.admin}
            allowed={props.allowPersonalProviders}
            loaded={props.policiesLoaded ?? false}
            status={props.policiesStatus ?? "idle"}
            busy={props.busy}
            onChange={props.onAllowPersonalProviders}
            onRefresh={props.onRefreshPolicies}
          />
        </Show>
        <ModelSection
          state={props.state}
          onHead={props.onHead}
          providers={props.providers}
          models={props.models}
          vendors={props.vendors}
          catalog={props.catalog}
          catalogLoadStatus={props.catalogLoadStatus}
          providersStatus={props.providersStatus}
          deploymentCredit={props.deploymentCredit}
          defaultThinking={props.defaultThinking}
          lastProviderDefault={props.lastProviderDefault}
          failure={props.failure}
          admin={props.admin}
          busy={props.busy}
          onCatalog={props.onCatalog}
          onRefreshCatalog={props.onRefreshCatalog}
          onRefreshProviders={props.onRefreshProviders}
          onNote={props.onNote}
          onConnect={props.onConnect}
          onProvider={props.onProvider}
          onProviderEdit={props.onProviderEdit}
          onRefresh={props.onRefresh}
          onTest={props.onTest}
          onAddModels={props.onAddModels}
          onRemoveModel={props.onRemoveModel}
          onSetModelsEnabled={props.onSetModelsEnabled}
          onRemove={props.onRemove}
          onDefault={props.onDefault}
          onSet={props.onSet}
          onReset={props.onReset}
          onSearchCatalog={props.onSearchCatalog}
          onPreviewProvider={props.onPreviewProvider}
          onTestProvider={props.onTestProvider}
          commands={props.commands}
          embedded
        />
      </Show>
      <Show when={shownScope() === "personal"}>
        <PersonalModelsSection
          shown
          embedded
          onHead={props.onHead}
          providers={props.providers}
          models={props.models}
          vendors={props.vendors}
          providersStatus={props.providersStatus}
          allowPersonalProviders={props.allowPersonalProviders}
          commands={props.commands}
          onNote={props.onNote}
          busy={props.busy}
          failure={props.failure}
          onRefreshProviders={props.onRefreshProviders}
          onConnect={props.onConnect}
          onProvider={props.onProvider}
          onRefresh={props.onRefresh}
          onTest={props.onTest}
          onAddModels={props.onAddModels}
          onRemoveModel={props.onRemoveModel}
          onSetModelsEnabled={props.onSetModelsEnabled}
          onEdit={(provider, changes) =>
            props.onProviderEdit ? props.onProviderEdit(provider, changes) : Promise.resolve(false)
          }
          onRemove={props.onRemove}
          onSet={props.onSet}
          onReset={props.onReset}
          onSearchCatalog={props.onSearchCatalog}
          onPreviewProvider={props.onPreviewProvider}
          onTestProvider={props.onTestProvider}
        />
      </Show>
    </div>
  );
}
