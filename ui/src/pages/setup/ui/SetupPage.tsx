import { createSignal, Show } from "solid-js";
import type { Account, Bot, CatalogVendor, Model, Provider, ProviderProtocol } from "@/shared/api";
import { t } from "@/shared/i18n";
import { rollD20 } from "@/shared/lib/d20";
import BotAvatar, {
  type BotColour,
  type BotShape,
  botColour,
  botShape,
} from "@/shared/ui/BotAvatar";
import Icon from "@/shared/ui/Icon";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import ProviderConnectForm, { type ProviderConnectInput } from "@/shared/ui/ProviderConnectForm";

interface ProviderInput {
  baseUrl: string;
  apiKey: string;
  protocol: ProviderProtocol;
  model: string;
  contextLimit: number;
  maxOutput: number;
}

type ConnectMode = "catalog" | "custom";

export interface SetupPageProps {
  account: Account;
  providers: Provider[];
  models: Model[];
  vendors: CatalogVendor[];
  bots: Bot[];
  busy: boolean;
  error: string | null;
  onConnectVendor: (input: ProviderConnectInput) => Promise<boolean>;
  onProvider: (input: ProviderInput) => Promise<boolean>;
  onBot: (name: string, picture: { shape: BotShape; colour: BotColour; value: number }) => void;
}

export default function SetupPage(props: SetupPageProps) {
  const [baseUrl, setBaseUrl] = createSignal("");
  const [apiKey, setApiKey] = createSignal("");
  const [protocol, setProtocol] = createSignal<ProviderProtocol>("chat_completions");
  const [model, setModel] = createSignal("");
  const [contextLimit, setContextLimit] = createSignal(128_000);
  const [maxOutput, setMaxOutput] = createSignal(8_192);
  const [manualError, setManualError] = createSignal<string | null>(null);
  // Until the User chooses, the catalog wins as soon as its read lands. A
  // choice already made is never taken back by a late catalog answer.
  const [chosenMode, setChosenMode] = createSignal<ConnectMode | null>(null);
  const [botName, setBotName] = createSignal("");
  const [roll, setRoll] = createSignal(rollD20());
  const [showAdvanced, setShowAdvanced] = createSignal(false);

  // A default Model is what a Bot needs; a Provider add is what brings one, so
  // the setup keeps asking for a Provider until the Space holds a default.
  const modelReady = () => props.models.some((model) => model.is_default);
  const connectable = () => props.vendors.filter((vendor) => vendor.selectable);
  const mode = () => chosenMode() ?? (connectable().length > 0 ? "catalog" : "custom");

  // The first keystroke in a form is a choice: a catalog answer that lands
  // after it must not replace the form or drop the key already typed into it.
  function touched(next: ConnectMode) {
    if (chosenMode() === null) setChosenMode(next);
  }

  function chooseMode(next: ConnectMode) {
    if (props.busy || next === mode()) return;
    setChosenMode(next);
    // Neither mode lends its key to the other. The catalog form also forgets
    // its overrides when it unmounts.
    setApiKey("");
    setManualError(null);
  }

  async function connectProvider(event: SubmitEvent) {
    event.preventDefault();
    if (props.busy) return;
    if (baseUrl().trim() === "" || apiKey().trim() === "" || model().trim() === "") {
      setManualError(t("setup.provider.required"));
      return;
    }
    setManualError(null);
    await props.onProvider({
      baseUrl: baseUrl().trim(),
      apiKey: apiKey(),
      protocol: protocol(),
      model: model().trim(),
      contextLimit: contextLimit(),
      maxOutput: maxOutput(),
    });
    setApiKey("");
  }

  const previewShape = () => (botName().trim() === "" ? "sparkle" : botShape(botName().trim()));
  const previewColour = () => (botName().trim() === "" ? "violet" : botColour(botName().trim()));

  function createBot(event: SubmitEvent) {
    event.preventDefault();
    if (props.busy || botName().trim() === "") return;
    props.onBot(botName().trim(), {
      shape: previewShape(),
      colour: previewColour(),
      value: roll(),
    });
  }

  return (
    <div class="setup">
      <header class="setup__head">
        <div class="setup__top">
          <LocaleSwitch class="setup__locale" />
        </div>
        <h1>{modelReady() ? t("setup.bot.title") : t("setup.provider.title")}</h1>
        <p class="setup__lede">{modelReady() ? t("setup.bot.lede") : t("setup.provider.lede")}</p>
        <div class="setup__progress-row">
          <div
            class="setup__progress"
            role="progressbar"
            aria-valuemin={1}
            aria-valuemax={2}
            aria-valuenow={modelReady() ? 2 : 1}
            aria-valuetext={modelReady() ? t("setup.step.two") : t("setup.step.one")}
          >
            <span class="setup__progress-seg is-on" />
            <span class={`setup__progress-seg ${modelReady() ? "is-on" : ""}`} />
          </div>
          <span class="setup__progress-text">
            {modelReady() ? t("setup.step.two") : t("setup.step.one")}
          </span>
        </div>
      </header>

      <Show when={props.error}>
        <p class="banner banner--error" role="alert">
          <Icon name="alert" size="sm" />
          {props.error}
        </p>
      </Show>

      <Show
        when={!modelReady()}
        fallback={
          <>
            <section class="panel">
              <div class="panel__head">
                <div>
                  <h2>
                    {props.providers.length === 1
                      ? t("setup.provider.connected.one")
                      : t("setup.provider.connected.many", { count: props.providers.length })}
                  </h2>
                </div>
                <span class="state state--done">
                  <span class="dot" />
                  {t("setup.ready")}
                </span>
              </div>
              <div class="panel__body">
                <div class="facts">
                  <div class="fact">
                    <span class="fact__label">{t("setup.baseUrl")}</span>
                    <span class="fact__value mono">{props.providers[0]?.base_url}</span>
                  </div>
                  <div class="fact">
                    <span class="fact__label">{t("setup.models")}</span>
                    <span class="fact__value">
                      {props.models.map((item) => item.name).join(", ") || t("setup.none")}
                    </span>
                  </div>
                </div>
              </div>
            </section>

            <form class="panel" onSubmit={createBot}>
              <div class="panel__head">
                <div>
                  <h2>{t("setup.bot.panelTitle")}</h2>
                </div>
              </div>
              <div class="panel__body">
                <div class="create-bot__preview">
                  <BotAvatar
                    name={botName()}
                    shape={previewShape()}
                    colour={previewColour()}
                    value={roll()}
                    size="xl"
                    pose="front"
                  />
                </div>
                <div class="create-bot__roll">
                  <span class="create-bot__legend" role="status" aria-live="polite">
                    {t("bots.new.rolled", { value: roll() })}
                  </span>
                  <button
                    class="btn btn--quiet create-bot__roll-button"
                    type="button"
                    disabled={props.busy}
                    onClick={() => setRoll(rollD20())}
                  >
                    {t("bots.new.roll")}
                  </button>
                </div>
                <label class="field">
                  <span class="field__label">{t("setup.bot.name")}</span>
                  <input
                    class="input"
                    name="bot_name"
                    maxlength={64}
                    placeholder="Scout"
                    required
                    value={botName()}
                    onInput={(event) => setBotName(event.currentTarget.value)}
                  />
                  <span class="field__hint">{t("setup.bot.nameHint")}</span>
                </label>
                <div class="access-row">
                  <span class="access-row__icon">
                    <Icon name="lock" size="sm" />
                  </span>
                  <span>
                    <b>{t("setup.bot.accessTitle")}</b>
                    <span>{t("setup.bot.accessHint")}</span>
                  </span>
                </div>
              </div>
              <div class="panel__foot">
                <button
                  class="btn btn--primary"
                  type="submit"
                  disabled={props.busy || botName().trim() === ""}
                >
                  {props.busy ? t("setup.bot.creating") : t("setup.bot.create")}
                  <Icon name="arrow-right" size="sm" />
                </button>
              </div>
            </form>
          </>
        }
      >
        <Show when={props.account.is_admin} fallback={<p class="banner">{t("setup.noAdmin")}</p>}>
          <section class="panel">
            <div class="panel__head">
              <div>
                <h2>{t("setup.provider.panelTitle")}</h2>
              </div>
              <span class="badge">{t("setup.adminOnly")}</span>
            </div>
            <div class="panel__body">
              <Show when={connectable().length > 0}>
                <fieldset class="provider-modes" aria-label={t("setup.provider.mode")}>
                  <button
                    class="provider-mode"
                    type="button"
                    aria-pressed={mode() === "catalog" ? "true" : "false"}
                    onClick={() => chooseMode("catalog")}
                  >
                    {t("setup.provider.catalog")}
                  </button>
                  <button
                    class="provider-mode"
                    type="button"
                    aria-pressed={mode() === "custom" ? "true" : "false"}
                    onClick={() => chooseMode("custom")}
                  >
                    {t("setup.provider.custom")}
                  </button>
                </fieldset>
              </Show>
              <p class="caption">{mode() === "catalog" ? t("settings.providers.addHint") : ""}</p>

              <Show
                when={mode() === "catalog"}
                fallback={
                  <form class="provider-connect" onSubmit={(event) => void connectProvider(event)}>
                    <div class="field-row">
                      <label class="field">
                        <span class="field__label">{t("setup.baseUrl")}</span>
                        <input
                          class="input mono"
                          name="base_url"
                          inputmode="url"
                          placeholder="http://127.0.0.1:8000/v1"
                          required
                          value={baseUrl()}
                          onInput={(event) => {
                            touched("custom");
                            setBaseUrl(event.currentTarget.value);
                          }}
                        />
                        <span class="field__hint">{t("setup.baseUrl.hint")}</span>
                      </label>
                      <label class="field">
                        <span class="field__label">{t("settings.providers.protocol")}</span>
                        <select
                          class="input"
                          name="protocol"
                          value={protocol()}
                          onChange={(event) => {
                            touched("custom");
                            setProtocol(event.currentTarget.value as ProviderProtocol);
                          }}
                        >
                          <option value="chat_completions">
                            {t("settings.protocol.chat_completions")}
                          </option>
                          <option value="openai_responses">
                            {t("settings.protocol.openai_responses")}
                          </option>
                          <option value="anthropic_messages">
                            {t("settings.protocol.anthropic_messages")}
                          </option>
                        </select>
                      </label>
                    </div>
                    <label class="field">
                      <span class="field__label">{t("setup.apiKey")}</span>
                      <input
                        class="input"
                        name="api_key"
                        type="password"
                        autocomplete="off"
                        required
                        aria-invalid={manualError() !== null ? "true" : "false"}
                        value={apiKey()}
                        onInput={(event) => {
                          touched("custom");
                          setApiKey(event.currentTarget.value);
                        }}
                      />
                      <span class="field__hint">{t("setup.apiKey.hint")}</span>
                    </label>
                    <label class="field">
                      <span class="field__label">{t("setup.model")}</span>
                      <input
                        class="input mono"
                        name="model"
                        placeholder="example-chat"
                        required
                        value={model()}
                        onInput={(event) => {
                          touched("custom");
                          setModel(event.currentTarget.value);
                        }}
                      />
                      <span class="field__hint">{t("setup.model.hint")}</span>
                    </label>

                    <button
                      class="link-btn"
                      type="button"
                      aria-expanded={showAdvanced() ? "true" : "false"}
                      onClick={() => {
                        touched("custom");
                        setShowAdvanced((open) => !open);
                      }}
                    >
                      <Icon name={showAdvanced() ? "chevron-up" : "chevron-down"} size="sm" />
                      {t("setup.advanced")}
                    </button>
                    <Show when={showAdvanced()}>
                      <div class="field-row">
                        <label class="field">
                          <span class="field__label">{t("setup.contextLimit")}</span>
                          <input
                            class="input mono"
                            type="number"
                            min="1"
                            value={contextLimit()}
                            onInput={(event) => {
                              touched("custom");
                              setContextLimit(Number(event.currentTarget.value));
                            }}
                          />
                        </label>
                        <label class="field">
                          <span class="field__label">{t("setup.maxOutput")}</span>
                          <input
                            class="input mono"
                            type="number"
                            min="1"
                            value={maxOutput()}
                            onInput={(event) => {
                              touched("custom");
                              setMaxOutput(Number(event.currentTarget.value));
                            }}
                          />
                        </label>
                      </div>
                    </Show>

                    <Show when={manualError()}>
                      <p class="field__error" role="alert">
                        {manualError()}
                      </p>
                    </Show>
                    <div class="provider-connect__actions">
                      <button class="btn btn--primary" type="submit" disabled={props.busy}>
                        {props.busy ? t("setup.connecting") : t("setup.connect")}
                        <Icon name="arrow-right" size="sm" />
                      </button>
                    </div>
                  </form>
                }
              >
                <ProviderConnectForm
                  vendors={props.vendors}
                  busy={props.busy}
                  onConnect={props.onConnectVendor}
                  onCancel={() => chooseMode("custom")}
                  submitLabel={t("setup.connect")}
                />
              </Show>
            </div>
            <div class="panel__foot">
              <span class="panel__note">{t("setup.provider.note")}</span>
            </div>
          </section>
        </Show>
      </Show>
    </div>
  );
}
