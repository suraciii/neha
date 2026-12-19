// One Models destination for Space and Personal Providers. A Space with
// personal access keeps the two lists apart with a scope switch; every other
// Space sees the Space workbench alone.
import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type { Model, Provider } from "@/shared/api";
import { t } from "@/shared/i18n";
import { modelUsable } from "@/shared/lib/models";
import Banner from "@/shared/ui/Banner";
import CheckRow from "@/shared/ui/CheckRow";
import { Select } from "@/shared/ui/Field";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import SegmentedControl from "@/shared/ui/SegmentedControl";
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

function ReviewModelSetting(props: {
  admin: boolean;
  models: Model[];
  providers: Provider[];
  configured: string | null;
  busy: boolean;
  attention?: number;
  onReviewModel?: (model: string | null) => Promise<boolean>;
}) {
  const [saving, setSaving] = createSignal(false);
  const [error, setError] = createSignal(false);
  let select: HTMLSelectElement | undefined;
  createEffect(
    () => props.attention ?? 0,
    (attention) => {
      if (attention === 0) return;
      queueMicrotask(() => {
        if (!select) return;
        select.scrollIntoView?.({ block: "nearest" });
        select.focus();
      });
    },
  );
  const usable = createMemo(() =>
    props.models
      .filter((model) => {
        const provider = props.providers.find((known) => known.id === model.provider);
        const scope = model.scope ?? provider?.scope ?? "space";
        if (scope === "personal" || provider?.scope === "personal") return false;
        return model.tools && modelUsable(model, props.providers);
      })
      .sort((left, right) =>
        (left.display_name ?? left.name).localeCompare(right.display_name ?? right.name),
      ),
  );
  const orphan = () =>
    props.configured !== null && !usable().some((model) => model.id === props.configured)
      ? props.configured
      : null;

  async function choose(value: string) {
    if (props.busy || saving() || !props.onReviewModel) return;
    setError(false);
    setSaving(true);
    let saved = false;
    try {
      saved = await props.onReviewModel(value === "" ? null : value);
    } catch {
      saved = false;
    } finally {
      setSaving(false);
    }
    if (!saved) {
      setError(true);
      if (select) select.value = props.configured ?? "";
    }
  }

  return (
    <Show when={props.admin}>
      <div class="settings-group settings-review-model">
        <h3 class="settings-group__title">{t("settings.approvals.model.title")}</h3>
        <p class="settings-section__meta">{t("settings.approvals.model.spaceNote")}</p>
        <Select
          ref={(element) => {
            select = element;
          }}
          inline
          size="sm"
          name="space_review_model"
          ariaLabel={t("settings.approvals.model.select")}
          value={props.configured ?? ""}
          disabled={props.busy || saving() || !props.onReviewModel}
          onChange={(event) => void choose(event.currentTarget.value)}
        >
          <option value="">{t("settings.approvals.model.follow")}</option>
          <For each={usable()}>
            {(model) => <option value={model.id}>{model.display_name ?? model.name}</option>}
          </For>
          <Show when={orphan()}>
            {(model) => (
              <option value={model()}>
                {t("settings.approvals.model.configured", { model: model() })}
              </option>
            )}
          </Show>
        </Select>
        <Show when={error()}>
          <p class="field__error" role="alert">
            {t("settings.approvals.model.error")}
          </p>
        </Show>
      </div>
    </Show>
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
        <CheckRow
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
        </CheckRow>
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
    // A legacy "Personal Models" anchor landed on this workbench with that scope
    // already selected; a current route passes nothing.
    initialScope?: "space" | "personal";
    reviewModelConfigured?: string | null;
    reviewModelFocus?: number;
    onReviewModel?: (model: string | null) => Promise<boolean>;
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
          onPreviewCatalog={props.onPreviewCatalog}
          onPreviewProvider={props.onPreviewProvider}
          onTestProvider={props.onTestProvider}
          embedded
        />
        <Show when={props.onReviewModel}>
          <ReviewModelSetting
            admin={props.admin}
            models={props.models}
            providers={props.providers}
            configured={props.reviewModelConfigured ?? null}
            busy={props.busy}
            attention={props.reviewModelFocus}
            onReviewModel={props.onReviewModel}
          />
        </Show>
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
          onPreviewCatalog={props.onPreviewCatalog}
          onPreviewProvider={props.onPreviewProvider}
          onTestProvider={props.onTestProvider}
        />
      </Show>
    </div>
  );
}
