// The custom-endpoint side of the Provider connection form: the address and
// protocol, the official-vendor offer, and the manual Model and Advanced
// controls. The model owns every draft; this view draws the controls.
import { Show } from "solid-js";
import type { ModelOverrides } from "@/shared/api";
import { t } from "@/shared/i18n";
import { protocolServesSpeech } from "@/shared/lib/domain";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import { Input, Select, Textarea } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import VendorPicker from "@/shared/ui/VendorPicker";
import type { ProviderConnectModel } from "./createProviderConnectModel";

type SpeechRole = NonNullable<ModelOverrides["speech"]>;

export default function CustomEndpointStep(props: { model: ProviderConnectModel }) {
  const m = props.model;
  const addressId = m.addressId;
  return (
    <>
      {/* The directory shows no mode switch of its own, so its custom step names
        the way back even when the filtered directory is empty. */}
      <Show when={m.directoryMode() || (m.props.onboarding === true && m.connectable().length > 0)}>
        <div class="provider-catalog__picked">
          <span class="provider-catalog__picked-name">{t("setup.provider.custom")}</span>
          <Button variant="link" onClick={() => m.chooseMode("catalog")}>
            {t("setup.provider.back")}
          </Button>
        </div>
      </Show>
      <div class="field-row">
        <div class="field">
          <label class="field__label" for={addressId}>
            {t("setup.baseUrl")}
          </label>
          <Input
            id={addressId}
            class="mono"
            name="base_url"
            inputmode="url"
            placeholder="http://127.0.0.1:8000/v1"
            required={true}
            ariaInvalid={m.showAddressError()}
            ariaDescribedBy={m.showAddressError() ? `${addressId}-error` : undefined}
            value={m.customBaseUrl()}
            onInput={(event) => m.editAddress(event.currentTarget.value)}
          />
          <Show when={m.showAddressError()}>
            <span id={`${addressId}-error`} class="field__error" role="alert">
              {m.error()}
            </span>
          </Show>
          <span class="field__hint">{t("setup.baseUrl.hint")}</span>
        </div>
        <label class="field" for="provider-protocol">
          <span class="field__label">{t("settings.providers.protocol")}</span>
          <Select
            id="provider-protocol"
            name="protocol"
            value={m.customProtocol()}
            onChange={(event) => {
              m.touchCustom();
              m.setCustomProtocol(
                event.currentTarget.value as
                  | "chat_completions"
                  | "openai_responses"
                  | "anthropic_messages",
              );
              m.invalidateDiscovery();
            }}
          >
            <option value="chat_completions">{t("settings.protocol.chat_completions")}</option>
            <option value="openai_responses">{t("settings.protocol.openai_responses")}</option>
            <option value="anthropic_messages">{t("settings.protocol.anthropic_messages")}</option>
          </Select>
        </label>
      </div>
      {/* An address that belongs to a catalog vendor gets its offer
          where the address is typed, not behind Advanced. Once taken,
          the same line names the choice and offers to change it. */}
      <Show when={m.officialVendor()}>
        {(entry) => (
          <div class="provider-preview-hint">
            <Show
              when={m.officialHint()}
              fallback={
                <>
                  <p class="caption">
                    {t("settings.providers.metadataVendor.adopted", {
                      vendor: m.displayVendorName(entry()),
                    })}
                  </p>
                  <Button
                    variant="link"
                    onClick={() => {
                      m.touchCustom();
                      m.setMetadataVendor("");
                      m.invalidateDiscovery();
                    }}
                  >
                    {t("settings.models.quick.change")}
                  </Button>
                </>
              }
            >
              {(hint) => (
                <>
                  <p class="caption">
                    {t("settings.providers.metadataVendor.official", {
                      vendor: m.displayVendorName(hint()),
                    })}
                  </p>
                  <Button
                    variant="link"
                    onClick={() => {
                      m.touchCustom();
                      m.setMetadataVendor(hint().id);
                      m.invalidateDiscovery();
                    }}
                  >
                    {t("settings.providers.metadataVendor.use", {
                      vendor: m.displayVendorName(hint()),
                    })}
                  </Button>
                </>
              )}
            </Show>
          </div>
        )}
      </Show>
      {/* Discovered Models take their capabilities from the endpoint and the
          catalog; a manual declaration is where a sparse reads_images
          override can be sent with the Model. */}
      <Show when={m.pickedNames().length === 0}>
        <Checkbox
          name="reads_images"
          checked={m.readsImages()}
          onChange={(checked) => {
            m.touchCustom();
            m.setReadsImages(checked);
            m.setManualOverrides((current) => {
              const next = { ...current };
              // Leaving the box unchecked restores inheritance from the
              // catalog instead of writing an explicit false override.
              if (checked) next.reads_images = true;
              else delete next.reads_images;
              return next;
            });
          }}
        >
          <span>{t("setup.readsImages")}</span>
        </Checkbox>
      </Show>
    </>
  );
}

export function CustomAdvancedStep(props: { model: ProviderConnectModel }) {
  const m = props.model;
  return (
    <>
      <div class="provider-manual">
        <Button
          variant="link"
          ariaExpanded={m.manualOpen()}
          onClick={() => {
            m.touchCustom();
            m.setManualOpen((open) => !open);
          }}
        >
          <Icon name={m.manualOpen() ? "chevron-up" : "chevron-down"} size="sm" />
          {t("settings.models.preview.manualToggle")}
        </Button>
        <Show when={m.manualOpen()}>
          <label class="field" for="provider-manual-model">
            <span class="field__label">{t("setup.model")}</span>
            <Textarea
              id="provider-manual-model"
              class="mono provider-manual__input"
              name="model"
              rows={2}
              placeholder="example-chat"
              ariaInvalid={m.errorField() === "model"}
              value={m.model()}
              onInput={(event) => {
                m.touchCustom();
                m.setModel(event.currentTarget.value);
                m.invalidateTest();
              }}
            />
            <span class="field__hint">{t("settings.models.preview.manualHint")}</span>
          </label>
          <Show when={m.pickedNames().length === 0 && protocolServesSpeech(m.customProtocol())}>
            <div class="field">
              <label class="field__label" for="provider-model-role">
                {t("settings.providers.modelRole")}
              </label>
              <Select
                id="provider-model-role"
                name="manual_model_role"
                ariaLabel={t("settings.providers.modelRole")}
                value={m.manualOverrides().speech ?? ""}
                onChange={(event) => {
                  m.touchCustom();
                  const value = event.currentTarget.value;
                  m.setManualOverrides((current) => {
                    const next = { ...current };
                    if (value === "") delete next.speech;
                    else next.speech = value as SpeechRole;
                    return next;
                  });
                }}
              >
                <option value="">{t("settings.providers.modelRole.chat")}</option>
                <option value="transcribe">{t("settings.providers.modelRole.transcribe")}</option>
                <option value="synthesize">{t("settings.providers.modelRole.synthesize")}</option>
              </Select>
              <span class="field__hint">{t("settings.providers.modelRole.hint")}</span>
            </div>
          </Show>
        </Show>
      </div>

      <Button
        variant="link"
        ariaExpanded={m.customAdvanced()}
        onClick={() => {
          m.touchCustom();
          m.setCustomAdvanced((open) => !open);
        }}
      >
        <Icon name={m.customAdvanced() ? "chevron-up" : "chevron-down"} size="sm" />
        {t("setup.advanced")}
      </Button>
      <Show when={m.customAdvanced()}>
        <label class="field" for="provider-name">
          <span class="field__label">{t("settings.providers.name")}</span>
          <Input
            id="provider-name"
            name="provider_name"
            autocomplete="off"
            placeholder={t("settings.providers.rename.placeholder")}
            value={m.providerName()}
            onInput={(event) => m.setProviderName(event.currentTarget.value)}
          />
          <span class="field__hint">{t("settings.providers.name.hint")}</span>
        </label>
        <div class="field">
          <span class="field__label">{t("settings.providers.metadataVendor")}</span>
          <VendorPicker
            name="metadata_vendor"
            ariaLabel={t("settings.providers.metadataVendor")}
            emptyLabel={t("settings.providers.metadataVendor.none")}
            searchPlaceholder={t("settings.models.quick.search")}
            value={m.metadataVendor()}
            options={m.connectable().map((entry) => ({
              value: entry.id,
              label: m.displayVendorName(entry),
            }))}
            onChange={(value) => {
              m.touchCustom();
              m.setMetadataVendor(value);
              m.invalidateDiscovery();
            }}
          />
          <span class="field__hint">{t("settings.providers.metadataVendor.hint")}</span>
        </div>
        <div class="field-row">
          <label class="field" for="provider-context-limit">
            <span class="field__label">{t("setup.contextLimit")}</span>
            <Input
              id="provider-context-limit"
              class="mono"
              name="context_limit"
              type="number"
              min="1"
              placeholder={t("setup.inheritDefault")}
              value={m.contextLimit()}
              onInput={(event) => {
                m.touchCustom();
                const text = event.currentTarget.value;
                // An empty field inherits again; it must never become an
                // explicit zero-token override.
                m.setContextLimit(text === "" ? "" : Number(text));
                m.setManualOverrides((current) => {
                  const next = { ...current };
                  if (text === "") delete next.context_limit;
                  else next.context_limit = Number(text);
                  return next;
                });
              }}
            />
          </label>
          <label class="field" for="provider-max-output">
            <span class="field__label">{t("setup.maxOutput")}</span>
            <Input
              id="provider-max-output"
              class="mono"
              name="max_output"
              type="number"
              min="1"
              placeholder={t("setup.inheritDefault")}
              value={m.maxOutput()}
              onInput={(event) => {
                m.touchCustom();
                const text = event.currentTarget.value;
                m.setMaxOutput(text === "" ? "" : Number(text));
                m.setManualOverrides((current) => {
                  const next = { ...current };
                  if (text === "") delete next.max_output;
                  else next.max_output = Number(text);
                  return next;
                });
              }}
            />
          </label>
        </div>
      </Show>
    </>
  );
}
