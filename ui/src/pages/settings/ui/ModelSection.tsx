// Space and Personal Models share one list. The scope determines ownership and
// which actions exist, never a second copy of a Provider's configuration.
import type { JSX } from "@solidjs/web";
import { createEffect, createMemo, createSignal, Show, untrack } from "solid-js";
import type {
  AccountCreditSummary,
  CatalogModelMatch,
  CatalogStatus,
  CatalogVendor,
  Commands,
  Model,
  ModelOverrideField,
  ModelOverrides,
  Provider,
  ProviderPreviewResult,
  ProviderProtocol,
  ProviderTestResult,
  ThinkingLevel,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  classifyDeploymentCreditState,
  isFreeDeploymentModel,
  isVoiceOnlyModel,
  modelProviderSource,
  modelUsable,
  providerSourceName,
  safeProviderName,
} from "@/shared/lib/models";
import { formatCredits, formatCreditsRemaining } from "@/shared/lib/usage";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import CreditSupportLink from "@/shared/ui/CreditSupportLink";
import DialogShell from "@/shared/ui/DialogShell";
import EmptyState from "@/shared/ui/EmptyState";
import Meter from "@/shared/ui/Meter";
import { LoadingState } from "@/shared/ui/Spinner";
import ProviderConnectForm, {
  type CustomProviderInput,
  type ProviderConnectInput,
  type ProviderPreviewInput,
} from "@/widgets/provider-connect";
import { consumeModelConfig, modelConfigRequest, modelConfigTarget } from "../model/route";
import type { SettingsReadStatus } from "../model/store";
import ModelConfigDialog from "./ModelConfigDialog";
import CatalogSection from "./settings/CatalogSection";
import ConnectedProviderCards from "./settings/ConnectedProviderCards";
import DefaultModel from "./settings/DefaultModel";
import type { SectionNote } from "./settings/SectionProps";
import type { createModelSectionState } from "./settings/sectionState";
import VoiceModelsFold from "./settings/VoiceModelsFold";
import WebSearchSection from "./settings/WebSearchSection";
import "./ModelSection.css";

function SectionShell(props: { embedded?: boolean; children: JSX.Element }) {
  return props.embedded ? (
    <div class="settings-models__scope">{props.children}</div>
  ) : (
    <section class="settings-section settings-models" aria-label={t("settings.section.models")}>
      {props.children}
    </section>
  );
}

export interface ModelSectionProps {
  state: ReturnType<typeof createModelSectionState>;
  providers: Provider[];
  models: Model[];
  vendors: CatalogVendor[];
  catalog: CatalogStatus | null;
  catalogLoadStatus: SettingsReadStatus;
  providersStatus: SettingsReadStatus;
  deploymentCredit?: AccountCreditSummary | null;
  defaultThinking?: ThinkingLevel | null;
  lastProviderDefault?: string | null;
  lastProviderId?: string | null;
  admin: boolean;
  busy: boolean;
  failure?: string | null;
  embedded?: boolean;
  personal?: boolean;
  allowPersonalProviders?: boolean;
  commands?: Commands;
  onCatalog: () => Promise<boolean>;
  onRefreshCatalog: () => Promise<void>;
  onRefreshProviders: () => Promise<void>;
  onNote: (note: SectionNote | null) => void;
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
  onProviderEdit?: (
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
  onDefault: (model: string) => Promise<boolean>;
  onSet: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  onReset: (model: string, fields: ModelOverrideField[]) => Promise<boolean>;
  onSearchCatalog?: (query: string, protocol: ProviderProtocol) => Promise<CatalogModelMatch[]>;
  onPreviewProvider: (input: ProviderPreviewInput) => Promise<ProviderPreviewResult>;
}

function DeploymentCredit(props: {
  credit: AccountCreditSummary;
  hasFreeModels?: boolean;
  admin?: boolean;
}) {
  const credit = () => props.credit;
  const state = createMemo(
    () =>
      classifyDeploymentCreditState({
        conversationReady: true,
        connectionAvailable: true,
        quotaKnown: true,
        credit: credit(),
        scope: { kind: "paid_deployment" },
      }).state,
  );
  const zeroGrant = () => credit().granted_micro_usd === 0;
  const paused = () => state() === "paused";
  const suspended = () => state() === "suspended";
  const exhausted = () => state() === "exhausted";
  const low = () => state() === "low";
  const spentOfGrant = () =>
    t("settings.spaceUsage.credit.detail", {
      spent: formatCredits(credit().spent_micro_usd),
      granted: formatCredits(credit().granted_micro_usd),
    });
  const pausedText = () =>
    t(props.admin ? "chat.quotaBanner.creditPausedAdmin" : "chat.quotaBanner.creditPausedMember");
  const suspendedText = () =>
    t(
      props.admin
        ? "chat.quotaBanner.creditSuspendedAdmin"
        : "chat.quotaBanner.creditSuspendedMember",
    );
  return (
    <div class="model-credit">
      <Show
        when={!zeroGrant()}
        fallback={
          <div class="model-credit__line">
            <Show
              when={paused() || suspended()}
              fallback={
                <>
                  <span>
                    {t("settings.spaceUsage.credit.remaining", {
                      remaining: formatCreditsRemaining(0),
                    })}{" "}
                    · {t("settings.models.deployment.notGranted")}
                  </span>
                  <Show when={props.hasFreeModels}>
                    <Badge>{t("settings.models.deployment.freeModelsAvailable")}</Badge>
                  </Show>
                </>
              }
            >
              <span>{paused() ? pausedText() : suspendedText()}</span>
            </Show>
          </div>
        }
      >
        <div class="model-credit__line">
          <span>
            {t("settings.spaceUsage.credit.remaining", {
              remaining: formatCreditsRemaining(credit().remaining_micro_usd),
            })}{" "}
            · {spentOfGrant()}
          </span>
          <Show when={paused()}>
            <Badge>{t("settings.models.deployment.paused")}</Badge>
          </Show>
          <Show when={!paused() && suspended()}>
            <Badge>{t("settings.models.deployment.suspended")}</Badge>
          </Show>
          <Show when={exhausted()}>
            <Badge>{t("settings.models.deployment.exhausted")}</Badge>
          </Show>
        </div>
        <Meter
          class="model-credit__meter"
          label={t("settings.spaceUsage.credit.title")}
          value={credit().spent_micro_usd}
          max={credit().granted_micro_usd}
          zeroMax="full"
          tone={exhausted() || suspended() ? "danger" : low() ? "warning" : "accent"}
          valueText={spentOfGrant()}
        />
        <Show when={exhausted() && props.hasFreeModels}>
          <p class="panel__note">{t("settings.models.deployment.freeAvailable")}</p>
        </Show>
      </Show>
      <Show when={(credit().exhausted || credit().low_credit) && credit().billing_support_url}>
        <CreditSupportLink
          href={credit().billing_support_url ?? null}
          label={t(suspended() || paused() ? "credit.contactOperator" : "credit.requestMore")}
        />
      </Show>
    </div>
  );
}

export default function ModelSection(props: ModelSectionProps) {
  const { configuring, setConfiguring, adding, setAdding } = untrack(() => props.state);
  const [voiceVisit, setVoiceVisit] = createSignal(0);
  const [addedId, setAddedId] = createSignal<string | null>(null);
  const [note, setLocalNote] = createSignal<string | null>(null);
  // Connection receipts include data from the write. Other actions report
  // through the shared Settings head. Only the latest action needs a note.
  function setNote(next: string | null) {
    props.onNote(null);
    setLocalNote(next);
  }
  function report(next: SectionNote | null) {
    setLocalNote(null);
    props.onNote(next);
  }
  const personal = () => props.personal === true;
  const canManage = () => (personal() ? props.allowPersonalProviders === true : props.admin);
  const providers = createMemo(() =>
    props.providers.filter((p) => (p.scope === "personal") === personal()),
  );
  const managed = createMemo(() => providers().filter((p) => p.scope !== "deployment"));
  const hosted = createMemo(() => providers().filter((p) => p.scope === "deployment"));
  const models = createMemo(() =>
    props.models.filter((m) => (m.scope === "personal") === personal()),
  );
  const hasFreeDeploymentModels = createMemo(() =>
    models().some(
      (model) => model.tools && isFreeDeploymentModel(model) && modelUsable(model, providers()),
    ),
  );
  const modelsFor = (id: string) => models().filter((model) => model.provider === id);
  const providerOf = (model: Model) => providers().find((p) => p.id === model.provider);
  const first = () => canManage() && props.providersStatus === "ready" && !providers().length;
  let list: HTMLDivElement | undefined;
  let addTrigger: HTMLButtonElement | undefined;
  let form: HTMLDivElement | undefined;
  let connectDialog: HTMLDivElement | undefined;
  const edit: NonNullable<ModelSectionProps["onProviderEdit"]> = (id, changes) =>
    props.onProviderEdit?.(id, changes) ?? Promise.resolve(false);

  function focusById(selector: string, id: string) {
    queueMicrotask(() => {
      const target = Array.from(
        list?.querySelectorAll<HTMLButtonElement>(`[${selector}]`) ?? [],
      ).find((el) => el.getAttribute(selector) === id);
      if (target?.isConnected && !target.closest("[hidden]")) {
        target.focus({ preventScroll: true });
        target.scrollIntoView?.({ block: "nearest" });
      }
    });
  }
  function showProvider(id: string) {
    setAdding(null);
    props.state.toggleProvider(id, true);
    focusById("data-provider-toggle", id);
  }
  // The write can return before the app's shared read has published the new
  // Provider. Wait for that exact row, not the first row with a similar name.
  createEffect(
    () => {
      const id = addedId();
      return id && managed().some((p) => p.id === id) ? id : null;
    },
    (id) => {
      if (!id) return;
      setAddedId(null);
      showProvider(id);
    },
  );
  function openConfig(model: Model) {
    if (!canManage() || model.scope === "deployment" || isVoiceOnlyModel(model)) return;
    setAdding(null);
    setConfiguring(model);
  }
  function closeConfig() {
    const model = configuring();
    setConfiguring(null);
    if (model) focusById("data-model-configure", model.id);
  }
  // A refreshed list can drop a Model, or replace it with a same-named one.
  // Keep a draft only while its exact target still exists in this scope.
  createEffect(
    () => {
      const current = configuring();
      const lostTarget =
        current &&
        props.providersStatus === "ready" &&
        (!managed().some((provider) => provider.id === current.provider) ||
          !modelsFor(current.provider).some(
            (entry) => entry.id === current.id && !isVoiceOnlyModel(entry),
          ));
      return { allowed: canManage(), lostTarget };
    },
    ({ allowed, lostTarget }) => {
      if (!allowed || lostTarget) setConfiguring(null);
      if (allowed) return;
      setAddedId(null);
      setAdding(null);
    },
  );
  createEffect(
    () =>
      [
        modelConfigRequest(),
        props.providersStatus,
        props.models,
        personal(),
        canManage(),
        managed(),
      ] as const,
    ([request, status, entries, isPersonal, allowed, owners]) => {
      if (!request || status !== "ready") return;
      if (request.scope && (request.scope === "personal") !== isPersonal) return;
      const target = modelConfigTarget(request, entries);
      if (target && (target.scope === "personal") !== isPersonal) return;
      if (
        !consumeModelConfig(request.seq) ||
        !target ||
        !allowed ||
        !owners.some((p) => p.id === target.provider)
      )
        return;
      props.state.toggleProvider(target.provider, true);
      openConfig(target);
    },
  );

  async function refresh(id: string) {
    if (props.busy) return false;
    setNote(null);
    const outcome = await props.onRefresh(id);
    if (outcome === "endpoint") setNote(t("settings.providers.refreshed"));
    else if (outcome === "metadata") setNote(t("settings.providers.refreshed.metadata"));
    return outcome;
  }
  async function remove(id: string) {
    if (props.busy) return;
    setNote(null);
    if (await props.onRemove(id)) {
      props.state.setArmedRemove(null);
      props.state.toggleProvider(id, false);
      setNote(t("settings.providers.removed"));
      queueMicrotask(() =>
        (first() ? form?.querySelector<HTMLElement>("input, button") : addTrigger)?.focus(),
      );
    }
  }
  async function makeDefault(id: string) {
    setNote(null);
    if (await props.onDefault(id)) setNote(t("settings.models.setDefault.done"));
  }
  function closeAdd() {
    const voice = adding() === "voice";
    setAdding(null);
    if (voice) setVoiceVisit((n) => n + 1);
    else queueMicrotask(() => addTrigger?.focus());
  }
  async function connect(input: ProviderConnectInput | CustomProviderInput) {
    if (!canManage()) return false;
    const voice = adding() === "voice";
    setAddedId(null);
    setNote(null);
    const done =
      "vendor" in input
        ? await props.onConnect(personal() ? { ...input, personal: true } : input)
        : await props.onProvider(personal() ? { ...input, personal: true } : input);
    if (!done) return false;
    setAdding(null);
    const receipt = managed().find((p) => p.id === props.lastProviderId);
    const vendor = receipt
      ? providerSourceName(receipt, props.vendors, providers())
      : safeProviderName(input.name ?? "") ||
        ("vendor" in input ? props.vendors.find((v) => v.id === input.vendor)?.name : null) ||
        safeProviderName(input.baseUrl ?? "") ||
        t("setup.provider.custom");
    const model = props.lastProviderDefault;
    setNote(
      !personal() && model
        ? t("settings.providers.added.default", { vendor, model })
        : t("settings.providers.added"),
    );
    if (voice) setVoiceVisit((n) => n + 1);
    else setAddedId(props.lastProviderId ?? null);
    return true;
  }
  const connection = (inline: boolean) => (
    <div class="model-add" ref={form}>
      <ProviderConnectForm
        vendors={props.vendors}
        busy={props.busy}
        personal={personal()}
        connectedProviders={managed()}
        onShowProvider={showProvider}
        voiceOnly={adding() === "voice"}
        cancelInCustom
        showCancel={!inline}
        failure={props.failure}
        initialMode="catalog"
        onConnect={connect}
        onProvider={connect}
        onPreviewProvider={props.onPreviewProvider}
        onTestProvider={props.onTestProvider}
        onCancel={closeAdd}
        submitLabel={t("setup.connect")}
      />
    </div>
  );
  const groups = (entries: () => Provider[], deployment: boolean) => (
    <ConnectedProviderCards
      providers={entries()}
      vendors={props.vendors}
      admin={!deployment && (personal() || props.admin)}
      maintain={!deployment && canManage()}
      busy={props.busy}
      openProviders={props.state.openProviders()}
      onToggleProvider={props.state.toggleProvider}
      armedRemove={props.state.armedRemove()}
      onArmRemove={props.state.setArmedRemove}
      onCancelRemove={() => props.state.setArmedRemove(null)}
      onRemove={remove}
      onRefresh={refresh}
      onTest={props.onTest}
      onTestProvider={props.onTestProvider}
      onEdit={edit}
      onSet={props.onSet}
      onReset={props.onReset}
      onConfigure={openConfig}
      modelsFor={modelsFor}
      defaultFor={(id) => !personal() && modelsFor(id).some((model) => model.is_default)}
    />
  );
  return (
    <SectionShell embedded={props.embedded}>
      <Show when={!personal() && providers().length > 0}>
        <DefaultModel
          admin={props.admin}
          busy={props.busy}
          models={models()}
          providers={providers()}
          vendors={props.vendors}
          deploymentCredit={props.deploymentCredit}
          thinking={props.defaultThinking}
          onDefault={makeDefault}
        />
      </Show>
      <Show when={!personal() && props.deploymentCredit}>
        {(credit) => (
          <DeploymentCredit
            credit={credit()}
            hasFreeModels={hasFreeDeploymentModels()}
            admin={props.admin}
          />
        )}
      </Show>
      <Show when={personal() && !canManage()}>
        <p class="panel__note">{t("settings.personalModels.disabled")}</p>
      </Show>
      <Show when={props.providersStatus === "error"}>
        <Banner
          tone="error"
          retryLabel={t("common.retry")}
          retryDisabled={props.busy}
          onRetry={() => void props.onRefreshProviders()}
        >
          {t("settings.read.error")}
        </Banner>
      </Show>
      <Show
        when={
          !providers().length &&
          (props.providersStatus === "idle" || props.providersStatus === "loading")
        }
      >
        <LoadingState class="rows__empty" label={t("common.loading")} />
      </Show>
      <Show when={note()}>
        <p class="panel__note settings-models__note" role="status">
          {note()}
        </p>
      </Show>
      <div class="model-providers" ref={list}>
        <Show when={first()}>
          <h3 class="model-list-head__title">{t("settings.providers.add")}</h3>
          {connection(true)}
        </Show>
        <Show when={managed().length || (hosted().length && canManage())}>
          <div class="model-list-head">
            <h3 class="model-list-head__title">{t("settings.models.connected")}</h3>
            <Show when={canManage()}>
              <Button
                ref={(el) => {
                  addTrigger = el;
                }}
                icon="plus"
                variant="soft"
                size="sm"
                disabled={props.busy || props.providersStatus === "loading"}
                onClick={() => {
                  setNote(null);
                  setAdding("all");
                }}
              >
                {t("settings.providers.add")}
              </Button>
            </Show>
          </div>
          {groups(managed, false)}
        </Show>
        <Show when={hosted().length}>
          <h3 class="model-list-head__title">{t("settings.models.deployment.title")}</h3>
          <p class="field__hint">{t("settings.models.deployment.hint")}</p>
          {groups(hosted, true)}
        </Show>
        <Show when={!canManage() && !providers().length && props.providersStatus === "ready"}>
          <EmptyState
            title={t(
              personal() ? "settings.personalModels.empty" : "settings.providers.empty.title",
            )}
            size="sm"
            align="start"
          />
        </Show>
      </div>
      <Show when={!first()}>
        <div class="model-services">
          <WebSearchSection
            dialog={props.state.search}
            scope={personal() ? "personal" : "space"}
            shown
            commands={props.commands}
            onNote={report}
          />
          <VoiceModelsFold
            dialog={props.state.voice}
            providers={providers()}
            models={models()}
            reopen={voiceVisit()}
            onAddProvider={canManage() ? () => setAdding("voice") : undefined}
            onShowProvider={showProvider}
          />
        </div>
      </Show>
      <Show when={!personal()}>
        <CatalogSection
          catalog={props.catalog}
          status={props.catalogLoadStatus}
          admin={props.admin}
          busy={props.busy}
          onCatalog={props.onCatalog}
          onRefresh={props.onRefreshCatalog}
          onNote={report}
        />
      </Show>
      <Show when={adding() && canManage()}>
        <DialogShell
          class="model-connect-dialog"
          size="sm"
          busy={props.busy}
          closeLabel={t("common.close")}
          onClose={closeAdd}
          panelRef={(el) => {
            connectDialog = el;
          }}
          inertSiblings
          restoreFocus={null}
          initialFocus={() =>
            window.matchMedia?.("(pointer: coarse)")?.matches
              ? connectDialog
              : (form?.querySelector<HTMLElement>(
                  '.search-input input, input:not([type="hidden"])',
                ) ?? connectDialog)
          }
          title={t(adding() === "voice" ? "settings.models.voiceAdd" : "settings.providers.add")}
        >
          {connection(false)}
        </DialogShell>
      </Show>
      <Show when={configuring()}>
        {(current) => (
          <ModelConfigDialog
            model={current()}
            vendor={providerOf(current())?.vendor ?? null}
            providerName={modelProviderSource(current(), models(), providers(), props.vendors)}
            protocol={providerOf(current())?.protocol ?? "chat_completions"}
            busy={props.busy}
            failure={props.failure}
            onClose={closeConfig}
            onSet={props.onSet}
            onReset={props.onReset}
            onSearchCatalog={props.onSearchCatalog}
          />
        )}
      </Show>
    </SectionShell>
  );
}
