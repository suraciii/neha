import { createEffect, createSignal, Show } from "solid-js";
import ModelCaps from "@/entities/provider-model";
import type { Model, ModelOverrideField, ModelOverrides } from "@/shared/api";
import { t } from "@/shared/i18n";
import { deprecated, maxOutputIsAuto, metadataUnavailable } from "@/shared/lib/domain";
import { isVoiceOnlyModel, modelEnabled, modelLabel } from "@/shared/lib/models";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import Switch from "@/shared/ui/Switch";
import Tooltip from "@/shared/ui/Tooltip";
import { modelRole } from "./modelRole";
import "./ModelRow.css";

// What an Admin stated on a Model, other than whether it is enabled: the switch
// is the Model's own state, not an override worth a second mark.
function customized(model: Model): boolean {
  return Object.keys(model.overrides ?? {}).some((field) => field !== "enabled");
}

// One Model inside its Provider: its name, what it can do, and the one switch
// that decides whether the Space may use it. The default Model carries its mark
// instead of a switch, so the Space can never be left without a default by a
// stray press here. Chat Models add the gear that opens their configuration
// page; a speech Model has nothing to configure there.
export default function ModelRow(props: {
  model: Model;
  vendor: string | null;
  protocol: string;
  admin: boolean;
  busy: boolean;
  // A Deployment Model is read-only in Settings: its own fields stay explained
  // but only the Operator changes them.
  configurable?: boolean;
  // Whether the Provider may serve its Models. A disabled Provider keeps its
  // Models' switches in place but greyed out, with the Provider's reason read
  // through the row.
  providerEnabled?: boolean;
  // The Hosted list has no Provider card header, so its rows carry the
  // disabled-provider mark themselves.
  showPausedMark?: boolean;
  // A row the reader just disabled while the Enabled filter is on stays in the
  // list with its undo, instead of vanishing under the pointer.
  retained?: boolean;
  onSet: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  onReset: (model: string, fields: ModelOverrideField[]) => Promise<boolean>;
  // Opens the Model's configuration page in place of the Models pane.
  onConfigure?: (model: Model) => void;
  // Keep the row mounted through both the write and a possible undo.
  onDisable?: (model: Model) => void;
}) {
  // The switch answers the press at once. A failed write puts the record's
  // value back; a successful one clears the local value when the refreshed
  // Model arrives.
  const [toggling, setToggling] = createSignal<boolean | null>(null);
  const [savingState, setSavingState] = createSignal(false);
  let toggle: HTMLInputElement | undefined;
  let restoreFocus = false;
  createEffect(
    () => !savingState() && !props.busy,
    (ready) => {
      if (!ready || !restoreFocus) return;
      restoreFocus = false;
      if (document.activeElement === document.body) toggle?.focus({ preventScroll: true });
    },
  );
  const model = () => props.model;
  const name = () => modelLabel(model());
  const role = () => modelRole(model());
  // Realtime voice Models keep no chat controls or configuration page; their
  // native engine settings belong to the voice path, not this chat row.
  const chat = () => role() === "chat" && !isVoiceOnlyModel(model());
  const enabled = () => modelEnabled(model());
  const checked = () => toggling() ?? enabled();
  const canConfigure = () =>
    chat() && props.admin && props.configurable !== false && props.onConfigure !== undefined;
  createEffect(
    () => model().overrides?.enabled,
    () => {
      setToggling(null);
    },
  );
  const hint = () =>
    maxOutputIsAuto(model(), props.vendor, props.protocol)
      ? t("model.metadataUnavailable.autoOutput")
      : t("model.metadataUnavailable.defaults");
  // A speech Model has no chat capabilities to explain, so the fallback hint
  // belongs to chat rows alone.
  const showsHint = () => chat() && metadataUnavailable(model(), props.vendor);

  async function flip(next: boolean, source: HTMLElement | undefined = toggle) {
    if (savingState() || props.busy || props.providerEnabled === false) return;
    restoreFocus = document.activeElement === source;
    if (!next) props.onDisable?.(model());
    setToggling(next);
    setSavingState(true);
    try {
      const saved = await props.onSet(model().id, { enabled: next });
      // A refused write keeps the record's own state; the effect above clears
      // the local value when the refreshed Model carries the answer instead.
      if (!saved) setToggling(null);
    } finally {
      setSavingState(false);
    }
  }

  return (
    <div
      class="model-row"
      data-model={model().id}
      data-kind={role()}
      data-disabled={enabled() ? undefined : "true"}
    >
      <div class="model-row__text">
        <div class="model-row__title">
          <span class="model-row__name">{name()}</span>
          <Show when={model().is_default}>
            <Badge tone="accent">{t("model.default")}</Badge>
          </Show>
          <Show when={props.showPausedMark === true && props.providerEnabled === false}>
            <Badge>{t("settings.providers.disabledState")}</Badge>
          </Show>
          <Show when={deprecated(model())}>
            <Badge tone="warning">{t("model.deprecated")}</Badge>
          </Show>
          <Show when={props.retained && !enabled()}>
            <small class="model-row__state" role="status">
              {t("settings.models.disable.state")}
            </small>
          </Show>
        </div>
        <div class="model-row__meta">
          <Show when={model().display_name && model().display_name !== model().name}>
            <span class="model-row__id mono">{model().name}</span>
          </Show>
          <Show when={chat()}>
            <ModelCaps model={model()} />
          </Show>
          <Show when={showsHint()}>
            <Show
              when={canConfigure()}
              fallback={
                <Tooltip content={hint()}>
                  <span class="model-note" role="img" aria-label={hint()}>
                    <Icon name="info" size="sm" />
                  </span>
                </Tooltip>
              }
            >
              <Tooltip content={hint()}>
                <button
                  type="button"
                  class="model-note model-note--action"
                  aria-label={`${hint()} ${t("settings.models.config.open", { name: name() })}`}
                  onClick={() => props.onConfigure?.(model())}
                >
                  <Icon name="info" size="sm" />
                </button>
              </Tooltip>
            </Show>
          </Show>
          <Show when={customized(model())}>
            <small class="model-row__modified">{t("settings.models.config.customized")}</small>
          </Show>
        </div>
      </div>
      <div class="model-row__actions">
        <Show when={props.retained && !enabled() && props.admin && props.configurable !== false}>
          <Button
            class="model-row__undo"
            variant="link"
            size="sm"
            ariaLabel={t("settings.models.disable.undoNamed", { name: name() })}
            disabled={props.busy || savingState() || props.providerEnabled === false}
            onClick={(event) => void flip(true, event.currentTarget)}
          >
            {t("settings.models.disable.undo")}
          </Button>
        </Show>
        <Show
          when={props.admin && props.configurable !== false && !model().is_default}
          fallback={
            <Show when={!props.admin && !enabled()}>
              <span class="model-row__readonly">{t("settings.models.disable.state")}</span>
            </Show>
          }
        >
          <Switch
            ref={(element) => {
              toggle = element;
            }}
            checked={checked()}
            disabled={props.busy || savingState() || props.providerEnabled === false}
            ariaDescribedBy={
              props.providerEnabled === false ? `provider-status-${model().provider}` : undefined
            }
            ariaLabel={
              enabled()
                ? t("settings.models.disable.named", { name: name() })
                : t("settings.models.enable.named", { name: name() })
            }
            onChange={(next) => void flip(next)}
          />
        </Show>
        <Show when={canConfigure()}>
          <IconButton
            icon="gear"
            label={t("settings.models.config.open", { name: name() })}
            data-model-configure={model().id}
            disabled={props.busy}
            onClick={() => props.onConfigure?.(model())}
          />
        </Show>
      </div>
    </div>
  );
}
