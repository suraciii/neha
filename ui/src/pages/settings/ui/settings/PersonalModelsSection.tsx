import { createEffect, createMemo, createSignal, Show } from "solid-js";
import type {
  CatalogModelMatch,
  CatalogVendor,
  Commands,
  Model,
  ModelOverrideField,
  ModelOverrides,
  Provider,
  ProviderPreviewResult,
  ProviderProtocol,
  ProviderTestResult,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { openShortcutLayer } from "@/shared/lib/interaction";
import { modelEnabled, modelLabel } from "@/shared/lib/models";
import Banner from "@/shared/ui/Banner";
import EmptyState from "@/shared/ui/EmptyState";
import IconButton from "@/shared/ui/IconButton";
import PageHeader from "@/shared/ui/PageHeader";
import ProviderConnectForm, {
  type CustomProviderInput,
  type ProviderConnectInput,
  type ProviderPreviewInput,
} from "@/widgets/provider-connect";
import { consumeModelConfig, modelConfigRequest } from "../../model/route";
import type { SettingsReadStatus } from "../../model/store";
import ModelConfigDialog from "../ModelConfigDialog";
import type { SettingsSectionHead } from "../SettingsDialog";
import ConnectedProviderCards from "./ConnectedProviderCards";
import type { SectionNote } from "./SectionProps";
import VoiceModelsFold from "./VoiceModelsFold";
import WebSearchSection from "./WebSearchSection";

// The Personal Models section: the Providers this User connected for their own
// private Bots. It uses the same Provider card as the Space list, so a reader
// learns one layout; a Personal Model has no Space default action.
export default function PersonalModelsSection(props: {
  shown: boolean;
  // The unified Models workbench owns the section heading.
  embedded?: boolean;
  /** Declares Add Provider in the Settings head instead of the list row. */
  onHead?: (head: SettingsSectionHead | null) => void;
  providers: Provider[];
  models: Model[];
  vendors: CatalogVendor[];
  providersStatus: SettingsReadStatus;
  allowPersonalProviders: boolean;
  // The command channel the Web search fold reads and writes through; absent
  // in standalone fixtures, where the fold stays hidden.
  commands?: Commands;
  // Reports a successful Web search write to the Settings dialog's one note.
  onNote?: (note: SectionNote | null) => void;
  busy: boolean;
  failure?: string | null;
  onRefreshProviders: () => Promise<void>;
  onConnect: (input: ProviderConnectInput) => Promise<boolean>;
  onProvider: (input: CustomProviderInput) => Promise<boolean>;
  onRefresh: (provider: string) => Promise<"endpoint" | "metadata" | false>;
  onTest: (provider: string) => Promise<ProviderTestResult>;
  onTestProvider?: (input: {
    provider?: string;
    baseUrl?: string;
    apiKey?: string;
    protocol?: ProviderProtocol;
    model?: string;
  }) => Promise<ProviderTestResult>;
  onAddModels: (provider: string, names: string[]) => Promise<boolean>;
  onRemoveModel: (provider: string, model: string) => Promise<boolean>;
  onSetModelsEnabled: (provider: string, models: string[], enabled: boolean) => Promise<boolean>;
  onEdit: (
    provider: string,
    changes: {
      enabled?: boolean;
      name?: string;
      base_url?: string;
      protocol?: ProviderProtocol;
      metadata_vendor?: string;
      api_key?: string;
    },
  ) => Promise<boolean>;
  onRemove: (provider: string) => Promise<boolean>;
  onSet: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  onReset: (model: string, fields: ModelOverrideField[]) => Promise<boolean>;
  onSearchCatalog?: (query: string, protocol: ProviderProtocol) => Promise<CatalogModelMatch[]>;
  onPreviewProvider: (input: ProviderPreviewInput) => Promise<ProviderPreviewResult>;
}) {
  const [enabledOnly, setEnabledOnly] = createSignal<Map<string, boolean>>(new Map());
  const toggleEnabledOnly = (provider: string, enabled: boolean) =>
    setEnabledOnly((current) => {
      const next = new Map(current);
      next.set(provider, enabled);
      return next;
    });
  const isOnlyEnabled = (provider: string) => enabledOnly().get(provider) === true;
  const [adding, setAdding] = createSignal(false);
  const [armedRemove, setArmedRemove] = createSignal<string | null>(null);
  const [openProvider, setOpenProvider] = createSignal<string | null>(null);
  const toggleOpenProvider = (provider: string | null) => {
    if (provider !== null && !enabledOnly().has(provider)) {
      const list = modelsOf(provider);
      const active = list.filter((model) => modelEnabled(model)).length;
      toggleEnabledOnly(provider, active > 0 && active < list.length);
    }
    setOpenProvider(provider);
  };
  const [note, setNote] = createSignal<string | null>(null);
  const [configuring, setConfiguring] = createSignal<Model | null>(null);
  let addTrigger: HTMLButtonElement | undefined;
  let addForm: HTMLDivElement | undefined;
  let configRoot: HTMLDivElement | undefined;

  const providerOf = (model: Model) => props.providers.find((entry) => entry.id === model.provider);
  function openConfig(model: Model) {
    setAdding(false);
    setConfiguring(model);
  }
  function closeConfig() {
    if (props.busy) return;
    const model = configuring();
    setConfiguring(null);
    if (!model) return;
    queueMicrotask(() => {
      // The gear carries the Model's id, so the same selector finds it whatever
      // language the button's accessible name is in.
      Array.from(document.querySelectorAll<HTMLButtonElement>("[data-model-configure]"))
        .find((element) => element.dataset.modelConfigure === model.id)
        ?.focus();
    });
  }
  const head = createMemo<SettingsSectionHead | null>(() => {
    if (!props.onHead) return null;
    const model = configuring();
    if (model) {
      return {
        title: modelLabel(model),
        backLabel: t("settings.models.config.back"),
        onBack: closeConfig,
        backDisabled: props.busy,
        subpageDepth: 1,
      };
    }
    if (!props.allowPersonalProviders || adding()) return null;
    return {
      action: (
        <IconButton
          ref={(element) => {
            addTrigger = element;
          }}
          icon="plus"
          variant="quiet"
          label={t("settings.providers.add")}
          disabled={props.busy || props.providersStatus === "loading"}
          onClick={() => {
            setNote(null);
            setAdding(true);
          }}
        />
      ),
    };
  });
  createEffect(
    () => head(),
    (value) => {
      props.onHead?.(value);
    },
  );
  createEffect(
    () => props.onHead,
    (onHead) => (onHead ? () => onHead(null) : undefined),
  );
  createEffect(
    () => configuring(),
    (model) => {
      if (!model) return;
      queueMicrotask(() => {
        configRoot?.querySelector<HTMLElement>("input, select, textarea, button")?.focus();
      });
      const layer = {
        id: "model-config",
        close: () => {
          if (props.busy) release = openShortcutLayer(layer);
          else closeConfig();
        },
      };
      let release = openShortcutLayer(layer);
      return () => release();
    },
  );
  // Disabling Personal Providers removes the permission that opened the editor.
  createEffect(
    () => props.allowPersonalProviders,
    (allowed) => {
      if (!allowed) setConfiguring(null);
    },
  );
  createEffect(
    () =>
      [
        modelConfigRequest(),
        props.providersStatus,
        props.models,
        props.allowPersonalProviders,
      ] as const,
    ([request, status, list, allowed]) => {
      if (!request || status !== "ready") return;
      if (request.scope && request.scope !== "personal") return;
      const target =
        request.model === "__default__"
          ? undefined
          : (list.find((entry) => entry.id === request.model && entry.scope === "personal") ??
            list.find((entry) => entry.name === request.model && entry.scope === "personal"));
      if (!target) {
        const spaceTarget =
          request.model === "__default__"
            ? list.find((entry) => entry.is_default && entry.scope !== "personal")
            : (list.find((entry) => entry.id === request.model && entry.scope !== "personal") ??
              list.find((entry) => entry.name === request.model && entry.scope !== "personal"));
        if (request.scope === "personal" || !spaceTarget) consumeModelConfig(request.seq);
        return;
      }
      if (!consumeModelConfig(request.seq)) return;
      if (!allowed) return;
      openConfig(target);
    },
  );

  // The Add action sits in the dialog head on a phone; opening the form brings
  // it into view, and Cancel gives the keyboard back to that action.
  createEffect(
    () => adding(),
    (open) => {
      if (!open) return;
      queueMicrotask(() => {
        addForm?.scrollIntoView?.({ block: "nearest" });
        addForm?.focus({ preventScroll: true });
      });
    },
  );

  const personalProviders = createMemo(() =>
    props.providers.filter((provider) => provider.scope === "personal"),
  );
  const modelsOf = (providerId: string) =>
    props.models.filter((model) => model.provider === providerId);

  async function refresh(providerId: string) {
    if (props.busy) return false;
    setNote(null);
    const outcome = await props.onRefresh(providerId);
    if (outcome === "endpoint") setNote(t("settings.providers.refreshed"));
    else if (outcome === "metadata") setNote(t("settings.providers.refreshed.metadata"));
    return outcome;
  }

  async function remove(providerId: string) {
    if (props.busy) return;
    setNote(null);
    if (await props.onRemove(providerId)) {
      setArmedRemove(null);
      setNote(t("settings.providers.removed"));
    }
  }

  function closeAdd() {
    setAdding(false);
    queueMicrotask(() => addTrigger?.focus());
  }

  const normalContent = () => (
    <>
      <Show when={!props.embedded}>
        <div class="model-head">
          <h2 class="settings-section__title">{t("settings.section.personal-models")}</h2>
        </div>
        <p class="settings-section__meta">{t("settings.personalModels.hint")}</p>
      </Show>

      <Show when={!props.allowPersonalProviders}>
        <p class="panel__note">{t("settings.personalModels.disabled")}</p>
      </Show>

      <Show when={props.providersStatus === "error"}>
        <Banner
          tone="error"
          retryLabel={t("common.retry")}
          retryDisabled={props.busy || props.providersStatus === "loading"}
          onRetry={() => void props.onRefreshProviders()}
        >
          {t("settings.read.error")}
        </Banner>
      </Show>
      <Show when={props.providersStatus === "idle" || props.providersStatus === "loading"}>
        <p class="rows__empty" role="status">
          {t("common.loading")}
        </p>
      </Show>

      <Show when={note()}>
        <p class="panel__note settings-models__note" role="status">
          {note()}
        </p>
      </Show>

      {/* The same shape as the Space list: what is connected first, and one
          deliberate Add action. In the dialog that action sits beside the pane
          title, so the everyday list carries no extra button. */}
      <Show when={props.allowPersonalProviders || personalProviders().length > 0}>
        <div class="model-list-head">
          <Show when={personalProviders().length > 0}>
            <h3 class="model-list-head__title">
              {t("settings.models.connected.count", { count: personalProviders().length })}
            </h3>
          </Show>
          <Show when={props.allowPersonalProviders && !adding() && !props.onHead}>
            <IconButton
              ref={(element) => {
                addTrigger = element;
              }}
              icon="plus"
              variant="quiet"
              label={t("settings.providers.add")}
              disabled={props.busy || props.providersStatus === "loading"}
              onClick={() => {
                setNote(null);
                setAdding(true);
              }}
            />
          </Show>
        </div>
      </Show>

      <Show
        when={personalProviders().length > 0}
        fallback={
          <Show when={!adding() && props.providersStatus === "ready"}>
            <EmptyState title={t("settings.personalModels.empty")} size="sm" align="start" />
          </Show>
        }
      >
        <ConnectedProviderCards
          providers={personalProviders()}
          vendors={props.vendors}
          admin
          busy={props.busy}
          maintain={props.allowPersonalProviders}
          openProvider={openProvider()}
          onToggleProvider={toggleOpenProvider}
          armedRemove={armedRemove()}
          onArmRemove={setArmedRemove}
          onCancelRemove={() => setArmedRemove(null)}
          onRemove={remove}
          onRefresh={refresh}
          onTest={props.onTest}
          onAddModels={props.onAddModels}
          onRemoveModel={props.onRemoveModel}
          onSetModelsEnabled={props.onSetModelsEnabled}
          onTestProvider={props.onTestProvider}
          onEdit={props.onEdit}
          onSet={props.onSet}
          onReset={props.onReset}
          onConfigure={openConfig}
          modelsFor={(id) => modelsOf(id)}
          totalFor={(id) => modelsOf(id).length}
          enabledFor={(id) => modelsOf(id).filter((model) => modelEnabled(model)).length}
          onlyEnabledFor={isOnlyEnabled}
          onToggleOnlyEnabled={toggleEnabledOnly}
        />
      </Show>

      <Show when={props.allowPersonalProviders}>
        <Show when={adding()}>
          <div
            class="model-add"
            ref={(element) => {
              addForm = element;
            }}
            tabindex={-1}
          >
            <span class="model-add__title">{t("settings.personalModels.add")}</span>
            <ProviderConnectForm
              vendors={props.vendors}
              busy={props.busy}
              cancelInCustom
              personal
              failure={props.failure}
              onConnect={async (input) => {
                setNote(null);
                const done = await props.onConnect({ ...input, personal: true });
                if (done) {
                  setAdding(false);
                  setNote(t("settings.providers.added"));
                }
                return done;
              }}
              onProvider={async (input) => {
                setNote(null);
                const done = await props.onProvider({ ...input, personal: true });
                if (done) {
                  setAdding(false);
                  setNote(t("settings.providers.added"));
                }
                return done;
              }}
              onPreviewProvider={props.onPreviewProvider}
              onTestProvider={props.onTestProvider}
              onCancel={closeAdd}
              submitLabel={t("setup.connect")}
            />
          </div>
        </Show>
      </Show>

      <VoiceModelsFold />

      <WebSearchSection
        scope="personal"
        shown={props.shown}
        commands={props.commands}
        onNote={(note) => props.onNote?.(note)}
      />
    </>
  );

  const content = () => (
    <>
      <Show when={configuring()}>
        {(model) => (
          <div
            class="model-config-page"
            ref={(element) => {
              configRoot = element;
            }}
          >
            <Show when={!props.onHead}>
              <PageHeader
                variant="subpage"
                title={modelLabel(model())}
                backLabel={t("settings.models.config.back")}
                onBack={closeConfig}
              />
            </Show>
            <ModelConfigDialog
              model={model()}
              vendor={providerOf(model())?.vendor ?? null}
              protocol={providerOf(model())?.protocol ?? "chat_completions"}
              busy={props.busy}
              onClose={closeConfig}
              onSet={props.onSet}
              onReset={props.onReset}
              onSearchCatalog={props.onSearchCatalog}
            />
          </div>
        )}
      </Show>
      <Show when={!configuring()}>{normalContent()}</Show>
    </>
  );

  return (
    <Show when={props.shown}>
      <Show
        when={!props.embedded}
        fallback={<div class="settings-section settings-models">{content()}</div>}
      >
        <section
          class="settings-section settings-models"
          aria-label={t("settings.section.personal-models")}
        >
          {content()}
        </section>
      </Show>
    </Show>
  );
}
