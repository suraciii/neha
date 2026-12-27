//! One connected Deployment Provider card: edit endpoint/protocol/vendor/key,
//! test connection, refresh models, add manual models, and manage model pricing
//! and publish state.

import { createSignal, For, Show } from "solid-js";
import type { ProviderProtocol, ProviderTestResult } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { providerTestMessage } from "@/shared/lib/models";
import { formatDeploymentModelRate } from "@/shared/lib/usage";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import EmptyState from "@/shared/ui/EmptyState";
import { Field, Input, Select } from "@/shared/ui/Field";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import PasswordInput from "@/shared/ui/PasswordInput";
import ProviderMark from "@/shared/ui/ProviderMark";
import Tooltip from "@/shared/ui/Tooltip";
import VendorPicker from "@/shared/ui/VendorPicker";
import {
  type AdminBillingController,
  toDeploymentProviderTestResult,
} from "../model/adminBillingActions";
import type {
  AdminModelView,
  AdminProviderView,
  AdminUpdateProviderInput,
} from "../model/hostTypes";

interface AdminProviderCardProps {
  provider: AdminProviderView;
  models: AdminModelView[];
  billing: AdminBillingController;
  busy: boolean;
  onConfigureModel: (model: AdminModelView, protocol: string) => void;
}

function protocolLabel(protocol: string): string {
  const key = `settings.protocol.${protocol}` as MessageKey;
  return t(key);
}

export default function AdminProviderCard(props: AdminProviderCardProps) {
  const [editing, setEditing] = createSignal(false);
  const [editName, setEditName] = createSignal("");
  const [editBaseUrl, setEditBaseUrl] = createSignal("");
  const [editProtocol, setEditProtocol] = createSignal<ProviderProtocol>("chat_completions");
  const [editMetadataVendor, setEditMetadataVendor] = createSignal("");
  const [editApiKey, setEditApiKey] = createSignal("");
  const [testing, setTesting] = createSignal(false);
  const [testResult, setTestResult] = createSignal<ProviderTestResult | null>(null);

  const [addingModel, setAddingModel] = createSignal(false);
  const [newModelName, setNewModelName] = createSignal("");
  const [newModelDisplayName, setNewModelDisplayName] = createSignal("");
  const [newModelFree, setNewModelFree] = createSignal(false);
  const [newModelPublish, setNewModelPublish] = createSignal(true);
  const [armedRemoveModel, setArmedRemoveModel] = createSignal<string | null>(null);

  function openEdit() {
    setEditing(true);
    setAddingModel(false);
    setTestResult(null);
    setEditName(props.provider.name);
    setEditBaseUrl(props.provider.base_url);
    setEditProtocol(
      props.provider.protocol === "openai_responses" ||
        props.provider.protocol === "anthropic_messages"
        ? props.provider.protocol
        : "chat_completions",
    );
    setEditMetadataVendor(props.provider.vendor ?? "");
    setEditApiKey("");
  }

  async function submitEdit(event: SubmitEvent) {
    event.preventDefault();
    const patch: AdminUpdateProviderInput = {};
    const name = editName().trim();
    if (name !== "" && name !== props.provider.name) patch.name = name;
    const baseUrl = editBaseUrl().trim();
    if (baseUrl !== "" && baseUrl !== props.provider.base_url) patch.base_url = baseUrl;
    if (editProtocol() !== props.provider.protocol) patch.protocol = editProtocol();
    const nextVendor = editMetadataVendor().trim() || null;
    if (nextVendor !== (props.provider.vendor ?? null)) patch.metadata_vendor = nextVendor;
    const key = editApiKey().trim();
    if (key !== "") patch.api_key = key;
    if (Object.keys(patch).length === 0) {
      setEditing(false);
      return;
    }
    const ok = await props.billing.updateProvider(props.provider.id, patch);
    if (ok) {
      setEditApiKey("");
      setEditing(false);
    }
  }

  async function runTest(useDraft: boolean) {
    if (testing()) return;
    setTesting(true);
    setTestResult(null);
    try {
      const response = useDraft
        ? await props.billing.testProviderDraft({
            provider_id: props.provider.id,
            base_url: editBaseUrl().trim() || undefined,
            protocol: editProtocol(),
            api_key: editApiKey().trim() || undefined,
          })
        : await props.billing.testProvider(props.provider.id);
      setTestResult(toDeploymentProviderTestResult(response));
    } catch (reason) {
      setTestResult({
        ok: false,
        status: "error" as ProviderTestResult["status"],
        latency_ms: 0,
        message: reason instanceof Error ? reason.message : t("console.error.generic"),
      });
    } finally {
      setTesting(false);
    }
  }

  async function submitAddModel(event: SubmitEvent) {
    event.preventDefault();
    const name = newModelName().trim();
    if (name === "") return;
    const ok = await props.billing.addModel(props.provider.id, {
      name,
      ...(newModelDisplayName().trim() === ""
        ? {}
        : { display_name: newModelDisplayName().trim() }),
      ...(newModelFree() ? { pricing: { input: 0, output: 0 } } : {}),
      published: newModelPublish() && newModelFree() ? true : undefined,
    });
    if (ok) {
      setNewModelName("");
      setNewModelDisplayName("");
      setNewModelFree(false);
      setAddingModel(false);
    }
  }

  return (
    <div class="host__card host__provider-card">
      <div class="host__provider-head">
        <div class="host__provider-identity">
          <ProviderMark
            name={props.provider.name}
            vendor={props.provider.vendor ?? undefined}
            size="sm"
          />
          <div class="host__space-main">
            <div class="host__provider-title-row">
              <strong>{props.provider.name}</strong>
              <Badge class="host__badge">
                {props.provider.published_count}/{props.provider.model_count}{" "}
                {t("console.admin.models.published")}
              </Badge>
              <Show when={!props.provider.enabled}>
                <Badge tone="warning" class="host__badge">
                  {t("console.admin.models.providerDisabled")}
                </Badge>
              </Show>
            </div>
            <span class="host__address">
              {protocolLabel(props.provider.protocol)} · {props.provider.base_url}
            </span>
          </div>
        </div>
        <div class="host__provider-actions">
          <Button
            variant="quiet"
            size="sm"
            disabled={props.busy}
            onClick={() => (editing() ? setEditing(false) : openEdit())}
          >
            {t("console.admin.models.editProvider")}
          </Button>
          <Button
            variant="quiet"
            size="sm"
            disabled={props.busy || testing()}
            onClick={() => void runTest(false)}
          >
            {testing()
              ? t("console.admin.models.testingProvider")
              : t("console.admin.models.testProvider")}
          </Button>
          <Button
            variant="quiet"
            size="sm"
            disabled={props.busy}
            onClick={() => void props.billing.refreshProvider(props.provider.id)}
          >
            {t("console.admin.models.refreshProvider")}
          </Button>
          <Button
            variant="quiet"
            size="sm"
            disabled={props.busy}
            onClick={() => {
              setAddingModel((open) => !open);
              setEditing(false);
            }}
          >
            {t("console.admin.models.addModel")}
          </Button>
          <Button
            variant="quiet"
            size="sm"
            disabled={props.busy}
            onClick={() =>
              void props.billing.updateProvider(props.provider.id, {
                enabled: !props.provider.enabled,
              })
            }
          >
            {t(
              props.provider.enabled
                ? "console.admin.models.disableProvider"
                : "console.admin.models.enableProvider",
            )}
          </Button>
          <InlineConfirm
            armed={props.billing.armedRemoveProvider() === props.provider.id}
            label={t("console.admin.models.removeProvider")}
            confirmLabel={t("console.admin.models.removeProvider_armed")}
            hint={t("console.admin.models.removeProvider_hint", { name: props.provider.name })}
            tone="danger"
            disabled={props.busy}
            onArm={() => void props.billing.removeProvider(props.provider)}
            onCancel={() => props.billing.setArmedRemoveProvider(null)}
            onConfirm={() => props.billing.removeProvider(props.provider)}
          />
        </div>
      </div>

      <Show when={testResult()}>
        {(result) => (
          <Banner
            tone={result().ok ? "success" : "error"}
            role="status"
            action={
              <Show when={result().suggested_base_url}>
                {(suggested) => (
                  <Button
                    variant="link"
                    size="sm"
                    onClick={() => {
                      if (!editing()) openEdit();
                      setEditBaseUrl(suggested());
                      setTestResult(null);
                    }}
                  >
                    {t("console.admin.models.useSuggestedUrl", { url: suggested() })}
                  </Button>
                )}
              </Show>
            }
          >
            {providerTestMessage(result())}
          </Banner>
        )}
      </Show>

      <Show when={editing()}>
        <form
          class="host__provider-subform host__billing-form"
          onSubmit={(e) => void submitEdit(e)}
        >
          <div class="host__billing-grid">
            <Field label={t("console.admin.models.displayName")}>
              <Input
                type="text"
                name="edit_provider_name"
                required
                value={editName()}
                disabled={props.busy}
                onInput={(e) => setEditName(e.currentTarget.value)}
              />
            </Field>
            <Field label={t("console.admin.models.providerProtocol")}>
              <Select
                name="edit_provider_protocol"
                value={editProtocol()}
                disabled={props.busy}
                onChange={(e) => setEditProtocol(e.currentTarget.value as ProviderProtocol)}
              >
                <option value="chat_completions">{t("settings.protocol.chat_completions")}</option>
                <option value="openai_responses">{t("settings.protocol.openai_responses")}</option>
                <option value="anthropic_messages">
                  {t("settings.protocol.anthropic_messages")}
                </option>
              </Select>
            </Field>
            <Field label={t("console.admin.models.providerUrl")}>
              <Input
                class="mono"
                type="url"
                name="edit_provider_url"
                required
                value={editBaseUrl()}
                disabled={props.busy}
                onInput={(e) => setEditBaseUrl(e.currentTarget.value)}
              />
            </Field>
            <Field label={t("settings.providers.metadataVendor")}>
              <VendorPicker
                name="edit_provider_metadata_vendor"
                ariaLabel={t("settings.providers.metadataVendor")}
                emptyLabel={t("settings.providers.metadataVendor.none")}
                searchPlaceholder={t("settings.models.quick.search")}
                value={editMetadataVendor()}
                disabled={props.busy}
                options={props.billing.catalogVendors().map((entry) => ({
                  value: entry.id,
                  label: entry.name,
                }))}
                onChange={setEditMetadataVendor}
              />
            </Field>
          </div>
          <Field
            label={t("console.admin.models.providerKey")}
            hint={t("console.admin.models.rotateKeyHint")}
          >
            <PasswordInput
              name="edit_provider_key"
              autocomplete="off"
              value={editApiKey()}
              disabled={props.busy}
              onInput={(e) => setEditApiKey(e.currentTarget.value)}
              showLabel={t("common.showSecret")}
              hideLabel={t("common.hideSecret")}
            />
          </Field>
          <div class="host__billing-actions">
            <Button
              variant="quiet"
              type="button"
              disabled={props.busy || testing()}
              onClick={() => void runTest(true)}
            >
              {testing()
                ? t("console.admin.models.testingProvider")
                : t("console.admin.models.testProvider")}
            </Button>
            <Button
              variant="quiet"
              type="button"
              disabled={props.busy}
              onClick={() => setEditing(false)}
            >
              {t("common.cancel")}
            </Button>
            <Button variant="primary" type="submit" disabled={props.busy}>
              {t("common.save")}
            </Button>
          </div>
        </form>
      </Show>

      <Show when={addingModel()}>
        <form
          class="host__provider-subform host__billing-form"
          onSubmit={(e) => void submitAddModel(e)}
        >
          <div class="host__billing-grid">
            <Field label={t("console.admin.models.addModelName")}>
              <Input
                class="mono"
                type="text"
                name="add_deployment_model_name"
                required
                placeholder="deepseek-chat"
                value={newModelName()}
                disabled={props.busy}
                onInput={(e) => setNewModelName(e.currentTarget.value)}
              />
            </Field>
            <Field label={t("console.admin.models.addModelDisplayName")}>
              <Input
                type="text"
                name="add_deployment_model_display_name"
                value={newModelDisplayName()}
                disabled={props.busy}
                onInput={(e) => setNewModelDisplayName(e.currentTarget.value)}
              />
            </Field>
          </div>
          <div class="host__provider-checks">
            <Checkbox
              name="add_deployment_model_free"
              checked={newModelFree()}
              disabled={props.busy}
              onChange={setNewModelFree}
            >
              <span>{t("console.admin.models.addModelFree")}</span>
            </Checkbox>
            <Show when={newModelFree()}>
              <Checkbox
                name="add_deployment_model_publish"
                checked={newModelPublish()}
                disabled={props.busy}
                onChange={setNewModelPublish}
              >
                <span>{t("console.admin.models.addModelPublish")}</span>
              </Checkbox>
            </Show>
          </div>
          <div class="host__billing-actions">
            <Button
              variant="quiet"
              type="button"
              disabled={props.busy}
              onClick={() => setAddingModel(false)}
            >
              {t("common.cancel")}
            </Button>
            <Button variant="primary" type="submit" disabled={props.busy}>
              {t("console.admin.models.addModel")}
            </Button>
          </div>
        </form>
      </Show>

      <Show
        when={props.models.length > 0}
        fallback={
          <EmptyState align="start" size="sm" title={t("console.admin.models.modelsEmpty")} />
        }
      >
        <div class="host__table-wrap host__provider-models">
          <table class="host__table">
            <thead>
              <tr>
                <th scope="col">{t("console.admin.tabs.models")}</th>
                <th scope="col">{t("settings.models.pricing.title")}</th>
                <th scope="col">{t("console.admin.credits.col.status")}</th>
                <th scope="col">{t("console.admin.credits.col.actions")}</th>
              </tr>
            </thead>
            <tbody>
              <For each={props.models}>
                {(model) => {
                  const rate = () => formatDeploymentModelRate(model.pricing);
                  return (
                    <tr>
                      <td data-label={t("console.admin.tabs.models")}>
                        <div class="host__billing-model">
                          <strong>{model.display_name ?? model.name}</strong>
                          <code class="host__id">{model.name}</code>
                        </div>
                      </td>
                      <td data-label={t("settings.models.pricing.title")}>
                        <div class="host__billing-price-view">
                          <span class="host__num">
                            {rate() ?? t("settings.models.pricing.unpriced")}
                          </span>
                          <IconButton
                            icon="edit"
                            size="sm"
                            label={t("console.admin.models.edit_aria", {
                              name: model.display_name ?? model.name,
                            })}
                            disabled={props.busy}
                            onClick={() => props.onConfigureModel(model, props.provider.protocol)}
                          />
                        </div>
                      </td>
                      <td data-label={t("console.admin.credits.col.status")}>
                        <div class="host__billing-badges">
                          <Badge class="host__badge">
                            {t(
                              model.published
                                ? "console.admin.models.published"
                                : "console.admin.models.draft",
                            )}
                          </Badge>
                          <Show when={model.is_default}>
                            <Badge class="host__badge">{t("console.admin.models.default")}</Badge>
                          </Show>
                        </div>
                      </td>
                      <td data-label={t("console.admin.credits.col.actions")}>
                        <div class="host__billing-row-actions">
                          <Tooltip
                            content={t("console.admin.models.priceHint")}
                            disabled={model.published || model.pricing !== null}
                          >
                            <Button
                              variant="quiet"
                              disabled={props.busy || (!model.published && model.pricing === null)}
                              onClick={() =>
                                void props.billing.updateModel(model.id, {
                                  published: !model.published,
                                })
                              }
                            >
                              {t(
                                model.published
                                  ? "console.admin.models.unpublish"
                                  : "console.admin.models.publish",
                              )}
                            </Button>
                          </Tooltip>
                          <Show when={model.published && !model.is_default && model.tools}>
                            <Button
                              variant="quiet"
                              disabled={props.busy}
                              onClick={() =>
                                void props.billing.updateModel(model.id, { is_default: true })
                              }
                            >
                              {t("console.admin.models.setDefault")}
                            </Button>
                          </Show>
                          <InlineConfirm
                            armed={armedRemoveModel() === model.id}
                            label={t("console.admin.models.removeModel")}
                            confirmLabel={t("console.admin.models.removeModel_armed")}
                            hint={t("console.admin.models.removeModel_hint", {
                              name: model.display_name ?? model.name,
                            })}
                            tone="danger"
                            disabled={props.busy}
                            onArm={() => setArmedRemoveModel(model.id)}
                            onCancel={() => setArmedRemoveModel(null)}
                            onConfirm={async () => {
                              setArmedRemoveModel(null);
                              await props.billing.removeModel(model.id);
                            }}
                          />
                        </div>
                      </td>
                    </tr>
                  );
                }}
              </For>
            </tbody>
          </table>
        </div>
      </Show>
    </div>
  );
}
