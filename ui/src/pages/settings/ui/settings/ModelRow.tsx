import { createEffect, createSignal, Show } from "solid-js";
import type { Model, ModelOverrideField, ModelOverrides } from "@/shared/api";
import { t } from "@/shared/i18n";
import { deprecated, metadataUnavailable } from "@/shared/lib/domain";
import { modelEnabled } from "@/shared/lib/modelPresentation";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import ModelCaps from "@/shared/ui/ModelCaps";
import ModelConfigDialog from "../ModelConfigDialog";

// One Model inside its Provider: its name, what it can do, and the two actions
// a reader takes on it. The configuration dialog owns every editable field, so
// the row itself stays a line.
export default function ModelRow(props: {
  model: Model;
  vendor: string | null;
  protocol: string;
  admin: boolean;
  busy: boolean;
  // A Deployment Model is read-only in Settings: its own fields stay explained
  // but only the Operator changes them.
  configurable?: boolean;
  // Whether the Provider may serve its Models. A paused Provider cannot make
  // one of them the Space default.
  providerEnabled?: boolean;
  // The Hosted list has no Provider card header, so its rows carry the paused
  // mark themselves.
  showPausedMark?: boolean;
  // A custom Provider's Models are declared by hand, so its rows own their
  // removal. A default Model stays: the Space needs one.
  removable?: boolean;
  onSet: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  onReset: (model: string, fields: ModelOverrideField[]) => Promise<boolean>;
  onDefault?: (model: string) => Promise<boolean>;
  onRemove?: (name: string) => Promise<string | null>;
}) {
  const [configuring, setConfiguring] = createSignal(false);
  const [removing, setRemoving] = createSignal(false);
  const [removeError, setRemoveError] = createSignal<string | null>(null);
  const [removeBusy, setRemoveBusy] = createSignal(false);
  let removeCancel: HTMLButtonElement | undefined;
  // The switch answers the press at once. A failed write puts the record's
  // value back; a successful one clears the local value when the refreshed
  // Model arrives.
  const [toggling, setToggling] = createSignal<boolean | null>(null);
  const [savingState, setSavingState] = createSignal(false);
  // An Admin who disables Personal Providers while this dialog is open takes
  // the editor away with the permission that opened it.
  createEffect(
    () => props.configurable,
    (configurable) => {
      if (configurable === false) setConfiguring(false);
    },
  );
  const model = () => props.model;
  const name = () => model().display_name ?? model().name;
  const enabled = () => modelEnabled(model());
  const canDefault = () => enabled() && props.providerEnabled !== false;
  const checked = () => toggling() ?? enabled();
  createEffect(
    () => model().overrides?.enabled,
    () => {
      setToggling(null);
    },
  );
  async function remove() {
    if (props.busy || removeBusy() || !props.onRemove) return;
    setRemoveBusy(true);
    setRemoveError(null);
    const failure = await props.onRemove(model().name);
    setRemoveBusy(false);
    if (failure !== null) {
      setRemoveError(failure === "" ? t("settings.models.model.remove.failed") : failure);
      return;
    }
    setRemoving(false);
  }
  return (
    <>
      <div class={enabled() ? "model-row" : "model-row is-disabled"}>
        <div class="model-row__text">
          <div class="model-row__title">
            <span class="model-row__name">{name()}</span>
            <Show when={model().is_default}>
              <span class="badge badge--default">{t("model.default")}</span>
            </Show>
            <Show when={!enabled()}>
              <span class="badge">{t("model.disabled")}</span>
            </Show>
            <Show when={props.showPausedMark === true && props.providerEnabled === false}>
              <span class="badge">{t("settings.providers.paused")}</span>
            </Show>
            <Show when={deprecated(model())}>
              <span class="badge badge--warning">{t("model.deprecated")}</span>
            </Show>
          </div>
          <div class="model-row__meta">
            <Show when={model().display_name && model().display_name !== model().name}>
              <span class="model-row__id mono">{model().name}</span>
            </Show>
            <ModelCaps model={model()} />
            <Show when={metadataUnavailable(model(), props.vendor)}>
              <span
                class="model-note"
                role="img"
                aria-label={t("model.metadataUnavailable")}
                title={t("model.metadataUnavailable")}
              >
                <Icon name="info" size="sm" />
              </span>
            </Show>
          </div>
        </div>
        <div class="model-row__actions">
          <Show when={props.admin && props.configurable !== false}>
            <button
              class="model-row__switch"
              type="button"
              role="switch"
              aria-checked={checked() ? "true" : "false"}
              title={
                model().is_default
                  ? t("settings.models.disable.default")
                  : enabled()
                    ? t("settings.models.disable")
                    : t("settings.models.enable")
              }
              aria-label={
                enabled()
                  ? t("settings.models.disable.named", { name: name() })
                  : t("settings.models.enable.named", { name: name() })
              }
              disabled={props.busy || savingState() || model().is_default}
              onClick={async () => {
                const next = !checked();
                setToggling(next);
                setSavingState(true);
                const saved = await props.onSet(model().id, { enabled: next });
                setSavingState(false);
                if (!saved) setToggling(null);
              }}
            >
              <span class="model-row__switch-track" aria-hidden="true">
                <span class="model-row__switch-thumb" />
              </span>
            </button>
          </Show>
          <Show
            when={
              props.admin && props.onDefault && !model().is_default && model().tools && canDefault()
            }
          >
            <button
              class="row-action"
              type="button"
              disabled={props.busy}
              onClick={() => void props.onDefault?.(model().id)}
            >
              {t("settings.models.setDefault")}
            </button>
          </Show>
          <Show when={props.admin && props.configurable !== false}>
            <Show when={props.removable === true && props.onRemove !== undefined}>
              <button
                class="row-action row-action--danger"
                type="button"
                disabled={props.busy || model().is_default}
                title={
                  model().is_default
                    ? t("settings.models.disable.default")
                    : t("settings.models.model.remove")
                }
                onClick={() => {
                  setRemoveError(null);
                  setRemoving(true);
                  queueMicrotask(() => removeCancel?.focus());
                }}
              >
                {t("settings.models.model.remove")}
              </button>
            </Show>
            <IconButton
              icon="gear"
              label={t("settings.models.config.open", { name: name() })}
              disabled={props.busy}
              onClick={() => setConfiguring(true)}
            />
          </Show>
        </div>
      </div>
      <Show when={removing()}>
        <fieldset class="model-remove" aria-label={t("settings.models.model.remove")}>
          <p class="caption">{t("settings.models.model.remove.hint")}</p>
          <div class="model-remove__actions">
            <button
              ref={removeCancel}
              class="btn btn--quiet"
              type="button"
              disabled={removeBusy()}
              onClick={() => setRemoving(false)}
            >
              {t("common.cancel")}
            </button>
            <button
              class="btn btn--danger"
              type="button"
              disabled={removeBusy() || props.busy}
              aria-busy={removeBusy() ? "true" : undefined}
              onClick={() => void remove()}
            >
              {t("settings.models.model.remove.confirm")}
            </button>
          </div>
          <Show when={removeError()}>
            <p class="field__error" role="alert">
              {removeError()}
            </p>
          </Show>
        </fieldset>
      </Show>
      <Show when={configuring()}>
        <ModelConfigDialog
          model={model()}
          vendor={props.vendor}
          protocol={props.protocol}
          busy={props.busy}
          onClose={() => setConfiguring(false)}
          onSet={props.onSet}
          onReset={props.onReset}
        />
      </Show>
    </>
  );
}
