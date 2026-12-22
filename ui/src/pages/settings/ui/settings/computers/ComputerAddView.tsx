// The Add Computer page: choose how to connect, then the one form that choice
// needs. The section owns which stage is open and its head and Escape layers;
// this view owns the draft forms and the pairing and create submissions.
import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import { api, type Computer } from "@/shared/api";
import { t } from "@/shared/i18n";
import { formatHourlyRate } from "@/shared/lib/usage";
import Button from "@/shared/ui/Button";
import CommandSnippet from "@/shared/ui/CommandSnippet";
import CopyableValue from "@/shared/ui/CopyableValue";
import CopyButton from "@/shared/ui/CopyButton";
import Disclosure from "@/shared/ui/Disclosure";
import { Field, Input } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import SubpageFormFoot from "@/shared/ui/SubpageFormFoot";
import SshComputerForm from "../SshComputerForm";
import { DESKTOP_RELEASES_URL } from "./presentation";
import type { ComputersViewContext } from "./types";

export default function ComputerAddView(props: { ctx: ComputersViewContext }) {
  const ctx = props.ctx;
  const sectionProps = ctx.props;
  const { state, model, pairing } = ctx;
  const {
    addStage,
    addOrigin,
    computerName,
    setComputerName,
    computerSharing,
    setComputerSharing,
    pairingCode,
    setPairingCode,
    pairToken,
    setPairToken,
  } = state;
  const { computeSupported, computeRate, desktopQuotaFull } = model;
  const [generatingToken, setGeneratingToken] = createSignal(false);
  const [tokenError, setTokenError] = createSignal(false);
  const [directCode, setDirectCode] = createSignal<{ code: string; expires_in: number } | null>(
    null,
  );
  const [generatingDirect, setGeneratingDirect] = createSignal(false);
  const [directError, setDirectError] = createSignal(false);
  // Generation answers belong to the pair stage that asked for them. Leaving
  // the stage or the page bumps this number, so a slow answer is dropped
  // instead of writing a token the User already left back into section state.
  let generation = 0;
  let disposed = false;
  onCleanup(() => {
    disposed = true;
    generation += 1;
  });
  createEffect(
    () => addStage(),
    (stage) => {
      if (stage === "pair") return;
      generation += 1;
      setGeneratingToken(false);
      setTokenError(false);
    },
  );

  const tokenMinutes = () => {
    const current = pairToken();
    return current === null ? 10 : Math.max(1, Math.round(current.expires_in / 60));
  };

  // The one-time token is minted on demand for this Space. A refusal shows
  // beside the button; a new token replaces the one on screen.
  async function generatePairToken() {
    if (sectionProps.busy || generatingToken()) return;
    sectionProps.onNote(null);
    setTokenError(false);
    setGeneratingToken(true);
    const run = ++generation;
    try {
      const created = await sectionProps.onCreatePairToken();
      if (disposed || run !== generation || addStage() !== "pair") return;
      if (created === null) {
        setTokenError(true);
        return;
      }
      setPairToken(created);
    } catch {
      if (!disposed && run === generation && addStage() === "pair") setTokenError(true);
    } finally {
      if (!disposed && run === generation) setGeneratingToken(false);
    }
  }

  // The pair's Next step, shared by the add form and an offline Local
  // Computer's detail page. The commands stay code literals, never catalog
  // copy, so the same words reach every locale.
  function onlineCommands(before: string) {
    return (
      <>
        {before} <code class="mono">neha computer service install</code>{" "}
        {t("settings.computers.pair.next.linux")} <code class="mono">neha computer run</code>{" "}
        {t("settings.computers.pair.next.after")}
      </>
    );
  }

  async function createComputer() {
    const name = computerName().trim();
    if (name === "" || sectionProps.busy || desktopQuotaFull()) return;
    sectionProps.onNote(null);
    if (await sectionProps.onCreate({ name, sharing: computerSharing() })) {
      setComputerName("");
      setComputerSharing("exclusive");
      sectionProps.onNote("settings.computers.create.done");
      ctx.leaveAdd();
    }
  }

  // A Local Space with direct access can pair a computer with a compact
  // encrypted code instead of a web-reachable origin and one-time token.
  async function generateDirectCode(): Promise<void> {
    if (sectionProps.busy || generatingDirect()) return;
    setDirectError(false);
    setGeneratingDirect(true);
    try {
      const created = await api.directPair(true);
      if (created.code) setDirectCode(created);
    } catch {
      setDirectError(true);
    } finally {
      setGeneratingDirect(false);
    }
  }

  async function addComputer() {
    const code = pairingCode().trim();
    if (code === "" || sectionProps.busy) return;
    sectionProps.onNote(null);
    const id = await sectionProps.onAdd(code);
    if (id === null) return;
    setPairingCode("");
    sectionProps.onNote("settings.computers.add.done");
    if (!ctx.revealComputer(id)) ctx.setPendingDetail(id);
  }

  return (
    <div
      class="computers-add"
      ref={(element) => {
        ctx.setAddBody(element);
      }}
    >
      <Show
        when={addOrigin() !== "edit"}
        fallback={
          <Show when={!sectionProps.onHead}>
            <h3 class="computers-add__title">{ctx.addStageTitle()}</h3>
          </Show>
        }
      >
        <Show when={!sectionProps.onHead}>
          <div class="computers-add__head">
            <IconButton
              icon="chevron-left"
              label={t("common.back")}
              class="computers-add__back"
              ref={(element) => {
                ctx.setAddBack(element);
              }}
              onClick={() => ctx.backFromAdd()}
            />
            <h2 class="computers-add__title" aria-live="polite">
              {ctx.addStageTitle()}
            </h2>
          </div>
        </Show>
      </Show>

      <Show when={addStage() === "choose"}>
        <div class="computers-add__options">
          <Show when={pairing.bridge() === null}>
            <section
              class="computers-add__option computers-add__option--recommended"
              aria-labelledby="computers-add-this-title"
            >
              <span class="computers-add__icon" aria-hidden="true">
                <Icon name="monitor" />
              </span>
              <span class="computers-add__option-text">
                <span class="computers-add__option-title" id="computers-add-this-title">
                  {t("settings.computers.add.thisComputer")}
                </span>
                <span class="computers-add__option-note">
                  {t("settings.computers.add.thisComputer.desc")}
                </span>
                <Button
                  variant="soft"
                  size="sm"
                  class="computers-add__download"
                  href={DESKTOP_RELEASES_URL}
                  target="_blank"
                  rel="noopener noreferrer"
                >
                  <Icon name="download" size="sm" />
                  {t("settings.computers.add.thisComputer.download")}
                </Button>
              </span>
            </section>
          </Show>
          <button
            class="computers-add__option"
            type="button"
            ref={(element) => ctx.optionTriggers.set("pair", element)}
            onClick={() => ctx.chooseAddStage("pair")}
          >
            <span class="computers-add__icon" aria-hidden="true">
              <Icon name="monitor" />
            </span>
            <span class="computers-add__option-text">
              <span class="computers-add__option-title">
                {t("settings.computers.add.option.pair")}
              </span>
            </span>
            <Icon name="chevron-right" size="sm" class="computers-add__chevron" />
          </button>
          <button
            class="computers-add__option"
            type="button"
            ref={(element) => ctx.optionTriggers.set("ssh", element)}
            onClick={() => ctx.chooseAddStage("ssh")}
          >
            <span class="computers-add__icon" aria-hidden="true">
              <Icon name="server" />
            </span>
            <span class="computers-add__option-text">
              <span class="computers-add__option-title">
                {t("settings.computers.add.option.ssh")}
              </span>
            </span>
            <Icon name="chevron-right" size="sm" class="computers-add__chevron" />
          </button>
          <Show when={sectionProps.computersCapability.desktops}>
            <button
              class="computers-add__option"
              type="button"
              ref={(element) => ctx.optionTriggers.set("hosted", element)}
              onClick={() => ctx.chooseAddStage("hosted")}
            >
              <span class="computers-add__icon" aria-hidden="true">
                <Icon name="cloud" />
              </span>
              <span class="computers-add__option-text">
                <span class="computers-add__option-title">
                  {t("settings.computers.add.hosted")}
                </span>
              </span>
              <Icon name="chevron-right" size="sm" class="computers-add__chevron" />
            </button>
          </Show>
        </div>
      </Show>

      <Show when={addStage() === "pair"}>
        <form
          class="panel__form computers-add__stage"
          onSubmit={(event) => {
            event.preventDefault();
            void addComputer();
          }}
        >
          <p class="field__hint">{t("settings.computers.pair.token.intro")}</p>
          <div class="computers-add__token-actions">
            <Button
              variant="primary"
              loading={generatingToken()}
              disabled={sectionProps.busy}
              onClick={() => void generatePairToken()}
            >
              {pairToken() === null
                ? t("settings.computers.pair.token.generate")
                : t("settings.computers.pair.token.regenerate")}
            </Button>
          </div>
          <Show when={tokenError()}>
            <span class="field__error" role="alert">
              {t("settings.computers.pair.token.error")}
            </span>
          </Show>
          <Show when={pairToken()}>
            {(current) => (
              <>
                <Field label={t("settings.computers.pair.token.label")}>
                  <CopyableValue
                    value={current().token}
                    valueClass="computers-add__address-value"
                    copyLabel={t("settings.computers.pair.token.copy")}
                    copiedLabel={t("settings.computers.pair.token.copied")}
                    failedLabel={t("settings.computers.pair.token.copyFailed")}
                  />
                </Field>
                <p class="field__hint">
                  {t("settings.computers.pair.token.expiry", { minutes: tokenMinutes() })}
                </p>
                <CommandSnippet
                  command={`neha computer pair --connect --space ${location.origin}`}
                  description="settings.computers.pair.token.commandHint"
                />
                <p class="field__hint">{t("settings.computers.pair.token.after")}</p>
              </>
            )}
          </Show>
          <Show when={sectionProps.isLocalDeployment}>
            <div class="computers-add__token-actions">
              <Button
                variant="quiet"
                loading={generatingDirect()}
                disabled={sectionProps.busy}
                onClick={() => void generateDirectCode()}
              >
                {t("settings.computers.pair.direct.generate")}
              </Button>
            </div>
            <Show when={directError()}>
              <span class="field__error" role="alert">
                {t("settings.computers.pair.direct.error")}
              </span>
            </Show>
            <Show when={directCode()}>
              {(current) => (
                <>
                  <div class="computers-add__address">
                    <span class="field__label">{t("settings.computers.pair.direct.label")}</span>
                    <code class="mono computers-add__address-value">{current().code}</code>
                    <CopyButton
                      value={current().code}
                      label={t("settings.computers.pair.direct.copy")}
                      copiedLabel={t("settings.computers.pair.direct.copied")}
                      failedLabel={t("settings.computers.pair.direct.copyFailed")}
                    />
                  </div>
                  <p class="field__hint">
                    {t("settings.computers.pair.direct.expiry", {
                      minutes: Math.max(1, Math.round(current().expires_in / 60)),
                    })}
                  </p>
                  <CommandSnippet
                    command="neha computer pair --connect"
                    description="settings.computers.pair.direct.commandHint"
                  />
                </>
              )}
            </Show>
          </Show>
          <p class="field__hint">
            {t("settings.computers.pair.linuxOneStep.before")}{" "}
            <code class="mono">--install-service</code>{" "}
            {t("settings.computers.pair.linuxOneStep.after")}
            {t("settings.computers.pair.linuxOneStep.after").endsWith("。") ? "" : " "}
            <a
              class="computers-add__hint-link"
              href={DESKTOP_RELEASES_URL}
              target="_blank"
              rel="noopener noreferrer"
            >
              {t("settings.computers.pair.installCli")}
            </a>
          </p>
          <p class="field__hint">{onlineCommands(t("settings.computers.pair.next.before"))}</p>
          <Disclosure class="computers-add__code" title={t("settings.computers.pair.code.title")}>
            <p class="field__hint">{t("settings.computers.pair.code.hint")}</p>
            <CommandSnippet
              command={`neha computer pair --space ${location.origin}`}
              description="settings.computers.pair.commandHint"
            />
            <Field label={t("settings.computers.pair.address")}>
              <CopyableValue
                value={location.origin}
                valueClass="computers-add__address-value"
                copyLabel={t("settings.computers.pair.copyAddress")}
                copiedLabel={t("settings.computers.pair.addressCopied")}
                failedLabel={t("settings.computers.pair.addressCopyFailed")}
              />
            </Field>
            <div class="settings-inline-add">
              <Field label={t("settings.computers.add.code")} forId="computer-pairing-code">
                <Input
                  id="computer-pairing-code"
                  class="mono"
                  name="pairing_code"
                  autocomplete="off"
                  spellcheck={false}
                  maxlength={16}
                  placeholder={t("settings.computers.add.placeholder")}
                  value={pairingCode()}
                  onInput={(event) => setPairingCode(event.currentTarget.value)}
                />
              </Field>
              <Button
                variant="primary"
                type="submit"
                disabled={sectionProps.busy || pairingCode().trim() === ""}
              >
                {sectionProps.busy ? t("common.working") : t("settings.computers.add.action")}
              </Button>
            </div>
          </Disclosure>
        </form>
      </Show>

      <Show when={addStage() === "hosted"}>
        <form
          class="panel__form computers-add__stage"
          onSubmit={(event) => {
            event.preventDefault();
            void createComputer();
          }}
        >
          <div class="field-row">
            <Field label={t("settings.computers.create.name")} forId="computer-name">
              <Input
                id="computer-name"
                name="computer_name"
                maxlength={64}
                value={computerName()}
                onInput={(event) => setComputerName(event.currentTarget.value)}
              />
            </Field>
            <Field label={t("settings.computers.create.sharing")} forId="computer-sharing">
              <SegmentedControl<Computer["sharing"]>
                label={t("settings.computers.create.sharing")}
                value={computerSharing()}
                items={[
                  {
                    value: "shared",
                    label: t("settings.computers.sharing.shared"),
                  },
                  {
                    value: "exclusive",
                    label: t("settings.computers.sharing.exclusive"),
                  },
                ]}
                onChange={setComputerSharing}
              />
            </Field>
          </div>
          <span class="field__hint">
            {t(
              computerSharing() === "shared"
                ? "settings.computers.create.sharedHint"
                : "settings.computers.create.exclusiveHint",
            )}
          </span>
          <Show when={!sectionProps.isLocalDeployment && computeSupported()}>
            <span class="field__hint">
              {computeRate() > 0
                ? t("settings.computers.create.rate", {
                    rate: formatHourlyRate(computeRate()),
                  })
                : t("settings.computers.create.free")}
            </span>
          </Show>
          <span class="field__hint">
            {t(
              sectionProps.computersCapability.limit === 1
                ? "settings.computers.desktop.quota.one"
                : "settings.computers.desktop.quota",
              {
                used: sectionProps.computersCapability.used,
                limit: sectionProps.computersCapability.limit,
              },
            )}
          </span>
          <Show
            when={sectionProps.computersCapability.used >= sectionProps.computersCapability.limit}
          >
            <span class="field__error" role="alert">
              {t("settings.computers.desktop.userFull")}
            </span>
          </Show>
          <Show
            when={
              sectionProps.computersCapability.used < sectionProps.computersCapability.limit &&
              sectionProps.computersCapability.space_used >=
                sectionProps.computersCapability.space_limit
            }
          >
            <span class="field__error" role="alert">
              {t("settings.computers.desktop.full")}
            </span>
          </Show>
          <Show when={sectionProps.computersCapability.always_on}>
            <span class="field__hint">{t("settings.computers.admin.alwaysOn")}</span>
          </Show>
          <SubpageFormFoot
            cancelLabel={t("common.cancel")}
            onCancel={() => ctx.backFromAdd()}
            confirmLabel={
              sectionProps.busy ? t("common.working") : t("settings.computers.create.action")
            }
            type="submit"
            busy={sectionProps.busy}
            confirmDisabled={computerName().trim() === "" || desktopQuotaFull()}
          />
        </form>
      </Show>

      <Show when={addStage() === "ssh"}>
        <div class="computers-add__stage">
          <SshComputerForm
            state={state}
            computers={sectionProps.computers}
            busy={sectionProps.busy}
            onPendingChange={ctx.setSshBusy}
            onProbe={sectionProps.onProbeSsh}
            publicHostsOnly={sectionProps.publicHostsOnly === true}
            onCreate={sectionProps.onCreateSsh}
            onUpdate={sectionProps.onUpdateSsh}
            onNote={sectionProps.onNote}
            onClose={() => ctx.closeSshStage()}
          />
        </div>
      </Show>
    </div>
  );
}
