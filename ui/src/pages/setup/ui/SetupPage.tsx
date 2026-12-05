import { createSignal, Show } from "solid-js";
import type { Account, Bot, CatalogVendor, Model, Provider } from "@/shared/api";
import { t } from "@/shared/i18n";
import { rollD20 } from "@/shared/lib/d20";
import BotAvatar, {
  type BotColour,
  type BotShape,
  botColour,
  botShape,
} from "@/shared/ui/BotAvatar";
import BotColourPicker from "@/shared/ui/BotColourPicker";
import Icon from "@/shared/ui/Icon";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import ProviderConnectForm, {
  type CustomProviderInput,
  type ProviderConnectInput,
} from "@/shared/ui/ProviderConnectForm";

export interface SetupPageProps {
  account: Account;
  providers: Provider[];
  models: Model[];
  vendors: CatalogVendor[];
  bots: Bot[];
  busy: boolean;
  error: string | null;
  /** The shell's last workspace read failed but kept its lists. */
  readFailed: boolean;
  onRetryWorkspace: () => void;
  onConnectVendor: (input: ProviderConnectInput) => Promise<boolean>;
  onProvider: (input: CustomProviderInput) => Promise<boolean>;
  onBot: (name: string, picture: { shape: BotShape; colour: BotColour; value: number }) => void;
}

export default function SetupPage(props: SetupPageProps) {
  const [botName, setBotName] = createSignal("");
  const [roll, setRoll] = createSignal(rollD20());
  const [chosenColour, setChosenColour] = createSignal<BotColour | null>(null);

  // A default Model is what a Bot needs; a Provider add is what brings one, so
  // the setup keeps asking for a Provider until the Space holds a default.
  const modelReady = () => props.models.some((model) => model.is_default);

  const previewShape = () => (botName().trim() === "" ? "sparkle" : botShape(botName().trim()));
  const previewColour = () =>
    chosenColour() ?? (botName().trim() === "" ? "violet" : botColour(botName().trim()));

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

      <Show when={props.error || props.readFailed}>
        <p class="banner banner--error" role="alert">
          <Icon name="alert" size="sm" />
          {props.error ?? t("roster.readFailed")}
          <Show when={props.readFailed}>
            <button class="banner__retry" type="button" onClick={props.onRetryWorkspace}>
              {t("boot.retry")}
            </button>
          </Show>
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
                <BotColourPicker
                  colour={previewColour()}
                  disabled={props.busy}
                  onPick={setChosenColour}
                />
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
              <ProviderConnectForm
                vendors={props.vendors}
                busy={props.busy}
                onConnect={props.onConnectVendor}
                onProvider={props.onProvider}
                onCancel={() => {}}
                cancelInCustom={false}
                submitLabel={t("setup.connect")}
              />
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
