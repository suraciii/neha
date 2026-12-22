import { createEffect, createSignal, Show } from "solid-js";
import ModelCaps from "@/entities/provider-model";
import type { Model, ModelOverrideField, ModelOverrides } from "@/shared/api";
import { t } from "@/shared/i18n";
import { deprecated, maxOutputIsAuto, metadataUnavailable } from "@/shared/lib/domain";
import { modelEnabled } from "@/shared/lib/models";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import Switch from "@/shared/ui/Switch";
import Tooltip from "@/shared/ui/Tooltip";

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
  onSet: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  onReset: (model: string, fields: ModelOverrideField[]) => Promise<boolean>;
  onDefault?: (model: string) => Promise<boolean>;
  // A custom Provider's Model can be removed; the Space default cannot, so the
  // caller omits the callback for it.
  onRemove?: () => Promise<void>;
  // Opens the Model's configuration page in place of the Models pane.
  onConfigure?: (model: Model) => void;
}) {
  const [confirmingRemove, setConfirmingRemove] = createSignal(false);
  // The switch answers the press at once. A failed write puts the record's
  // value back; a successful one clears the local value when the refreshed
  // Model arrives.
  const [toggling, setToggling] = createSignal<boolean | null>(null);
  const [savingState, setSavingState] = createSignal(false);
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
  return (
    <div class={enabled() ? "model-row" : "model-row is-disabled"} data-model={model().id}>
      <div class="model-row__text">
        <div class="model-row__title">
          <span class="model-row__name">{name()}</span>
          <Show when={model().is_default}>
            <Badge tone="accent">{t("model.default")}</Badge>
          </Show>
          <Show when={!enabled()}>
            <Badge>{t("model.disabled")}</Badge>
          </Show>
          <Show when={props.showPausedMark === true && props.providerEnabled === false}>
            <Badge>{t("settings.providers.paused")}</Badge>
          </Show>
          <Show when={deprecated(model())}>
            <Badge tone="warning">{t("model.deprecated")}</Badge>
          </Show>
        </div>
        <div class="model-row__meta">
          <Show when={model().display_name && model().display_name !== model().name}>
            <span class="model-row__id mono">{model().name}</span>
          </Show>
          <ModelCaps model={model()} />
          <Show when={metadataUnavailable(model(), props.vendor)}>
            {(() => {
              const hint = () =>
                maxOutputIsAuto(model(), props.vendor, props.protocol)
                  ? t("model.metadataUnavailable.autoOutput")
                  : t("model.metadataUnavailable.defaults");
              return (
                <Show
                  when={props.admin && props.configurable !== false && props.onConfigure}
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
              );
            })()}
          </Show>
        </div>
      </div>
      <div class="model-row__actions">
        <Show when={props.admin && props.configurable !== false}>
          <Switch
            checked={checked()}
            disabled={props.busy || savingState() || model().is_default}
            title={
              model().is_default
                ? t("settings.models.disable.default")
                : enabled()
                  ? t("settings.models.disable")
                  : t("settings.models.enable")
            }
            ariaLabel={
              enabled()
                ? t("settings.models.disable.named", { name: name() })
                : t("settings.models.enable.named", { name: name() })
            }
            onChange={async (next) => {
              setToggling(next);
              setSavingState(true);
              const saved = await props.onSet(model().id, { enabled: next });
              setSavingState(false);
              if (!saved) setToggling(null);
            }}
          />
        </Show>
        <Show
          when={
            props.admin && props.onDefault && !model().is_default && model().tools && canDefault()
          }
        >
          <Button
            variant="ghost"
            size="sm"
            disabled={props.busy}
            onClick={() => void props.onDefault?.(model().id)}
          >
            {t("settings.models.setDefault")}
          </Button>
        </Show>
        <Show when={props.admin && props.configurable !== false}>
          <IconButton
            icon="gear"
            label={t("settings.models.config.open", { name: name() })}
            data-model-configure={model().id}
            disabled={props.busy}
            onClick={() => props.onConfigure?.(model())}
          />
        </Show>
        <Show when={props.admin && props.onRemove}>
          <InlineConfirm
            armed={confirmingRemove()}
            label={t("settings.providers.removeModel")}
            confirmLabel={t("settings.providers.removeModel.confirm")}
            hint={t("settings.providers.removeModel.hint")}
            tone="neutral"
            disabled={props.busy}
            actionVariant="ghost-danger"
            actionSize="sm"
            onArm={() => setConfirmingRemove(true)}
            onCancel={() => setConfirmingRemove(false)}
            onConfirm={async () => {
              await props.onRemove?.();
              setConfirmingRemove(false);
            }}
          />
        </Show>
      </div>
    </div>
  );
}
