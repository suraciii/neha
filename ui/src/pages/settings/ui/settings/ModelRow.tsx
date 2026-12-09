import { createEffect, createSignal, Show } from "solid-js";
import type { Model, ModelOverrideField, ModelOverrides } from "@/shared/api";
import { t } from "@/shared/i18n";
import { deprecated, metadataUnavailable } from "@/shared/lib/domain";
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
  onSet: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  onReset: (model: string, fields: ModelOverrideField[]) => Promise<boolean>;
  onDefault?: (model: string) => Promise<boolean>;
}) {
  const [configuring, setConfiguring] = createSignal(false);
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
  return (
    <>
      <div class="model-row">
        <div class="model-row__text">
          <div class="model-row__title">
            <span class="model-row__name">{name()}</span>
            <Show when={model().is_default}>
              <span class="badge badge--default">{t("model.default")}</span>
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
          <Show when={props.admin && props.onDefault && !model().is_default && model().tools}>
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
            <IconButton
              icon="gear"
              label={t("settings.models.config.open", { name: name() })}
              disabled={props.busy}
              onClick={() => setConfiguring(true)}
            />
          </Show>
        </div>
      </div>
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
