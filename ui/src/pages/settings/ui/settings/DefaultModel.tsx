import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  Show,
} from "solid-js";
import type {
  AccountCreditSummary,
  CatalogVendor,
  Model,
  Provider,
  ThinkingLevel,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  deploymentCreditGateOf,
  isDeploymentModelBlocked,
  isFreeDeploymentModel,
  isVoiceOnlyModel,
  modelEnabled,
  modelLabel,
  modelProviderSource,
  providerEnabled,
  providerSourceName,
} from "@/shared/lib/models";
import Combobox from "@/shared/ui/Combobox";
import Icon from "@/shared/ui/Icon";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";
import ProviderMark from "@/shared/ui/ProviderMark";

// A saved default stays legible even if the Provider read is incomplete. Only
// selectable, non-Personal chat Models may change it.
export default function DefaultModel(props: {
  models: Model[];
  providers: Provider[];
  vendors: CatalogVendor[];
  deploymentCredit?: AccountCreditSummary | null;
  thinking?: ThinkingLevel | null;
  admin: boolean;
  busy: boolean;
  onDefault: (id: string) => Promise<void>;
}) {
  const [menu, setMenu] = createSignal(false);
  const [query, setQuery] = createSignal("");
  const [width, setWidth] = createSignal(320);
  const [restore, setRestore] = createSignal(false);
  const identityId = createUniqueId();
  let root: HTMLElement | undefined;
  let trigger: HTMLButtonElement | undefined;
  const model = createMemo(() => props.models.find((entry) => entry.is_default));
  const byId = createMemo(() => new Map(props.providers.map((entry) => [entry.id, entry])));
  const currentProvider = () => byId().get(model()?.provider ?? "");
  const source = (entry: Model) =>
    modelProviderSource(entry, props.models, props.providers, props.vendors);
  const creditGate = createMemo(() => deploymentCreditGateOf(props.deploymentCredit));
  const options = createMemo(() => {
    const gate = creditGate();
    return props.providers
      .filter(providerEnabled)
      .flatMap((provider) =>
        props.models.filter(
          (entry) =>
            entry.provider === provider.id && modelEnabled(entry) && !isVoiceOnlyModel(entry),
        ),
      )
      .map((entry) => {
        const via = source(entry);
        const label = modelLabel(entry);
        const parts = [via];
        if (!entry.tools) {
          parts.push(t("settings.models.setDefault.noTools"));
        } else if (isDeploymentModelBlocked(entry, gate)) {
          parts.push(
            gate.suspended
              ? t("bot.model.suspended")
              : gate.globalPaused
                ? t("bot.model.paused")
                : t("bot.model.needsCredits"),
          );
        } else if (isFreeDeploymentModel(entry)) {
          parts.push(t("bot.model.free"));
        }
        return {
          value: entry.id,
          label,
          description: parts.join(" · "),
          keywords: `${label} ${entry.name} ${via}`.toLowerCase(),
          disabled: !entry.tools,
        };
      });
  });
  const alternative = () => options().some((item) => !item.disabled && item.value !== model()?.id);
  const filtered = createMemo(() => {
    const words = query().toLowerCase().trim().split(/\s+/);
    return options().filter((item) => words.every((word) => item.keywords.includes(word)));
  });
  function change(id: string) {
    if (props.busy || !props.admin || model()?.id === id) return;
    if (!options().some((entry) => !entry.disabled && entry.value === id)) return;
    setRestore(true);
    void props.onDefault(id);
  }
  createEffect(
    () => restore() && !props.busy,
    (ready) => {
      if (!ready) return;
      queueMicrotask(() => {
        if (props.busy || !restore()) return;
        setRestore(false);
        root
          ?.querySelector<HTMLButtonElement>("button.model-default")
          ?.focus({ preventScroll: true });
      });
    },
  );
  function measure(el: HTMLElement) {
    root = el;
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(([entry]) => {
      if (entry?.contentRect.width) setWidth(entry.contentRect.width);
    });
    observer.observe(el);
    onCleanup(() => observer.disconnect());
  }
  const identity = () => (
    <>
      <span class="model-default__mark" aria-hidden="true">
        <Show when={currentProvider()} fallback={<Icon name="layers" />}>
          {(provider) => (
            <ProviderMark
              bare
              name={providerSourceName(provider(), props.vendors, props.providers)}
              vendor={provider().vendor}
            />
          )}
        </Show>
      </span>
      <span class="model-default__text" id={identityId}>
        <span class="model-default__legend">{t("settings.models.default")}</span>
        <span class="model-default__value">
          <Show
            when={model()}
            fallback={
              props.admin && alternative()
                ? t("settings.models.default.choose")
                : t("settings.models.default.none")
            }
          >
            {(current) => (
              <>
                <span>{modelLabel(current())}</span>
                <small>{source(current())}</small>
              </>
            )}
          </Show>
        </span>
      </span>
    </>
  );
  return (
    <section
      ref={measure}
      class="model-default-card"
      aria-label={t("settings.models.default.title")}
    >
      <Show
        when={props.admin && alternative()}
        fallback={<div class="model-default">{identity()}</div>}
      >
        <Show
          when={options().length >= 5}
          fallback={
            <>
              <button
                ref={trigger}
                type="button"
                class="model-default"
                aria-haspopup="menu"
                disabled={props.busy}
                aria-expanded={menu() ? "true" : "false"}
                onClick={() => setMenu(!menu())}
              >
                {identity()}
                <Icon name="chevron-down" size="sm" />
              </button>
              <MenuPanel
                label={t("settings.models.default.title")}
                anchor={trigger}
                open={menu()}
                minWidth={width()}
                maxWidth={width()}
                onClose={() => setMenu(false)}
              >
                <For each={options()}>
                  {(option) => (
                    <MenuItem
                      label={option.label}
                      hint={option.description}
                      checked={option.value === model()?.id}
                      iconEnd={option.value === model()?.id ? "check" : undefined}
                      disabled={props.busy || option.disabled}
                      onSelect={() => change(option.value)}
                    />
                  )}
                </For>
              </MenuPanel>
            </>
          }
        >
          <Combobox
            class="model-default-picker"
            triggerClass="model-default"
            triggerContent={identity}
            label={t("settings.models.default.title")}
            describedBy={identityId}
            value={model()?.id ?? ""}
            onChange={change}
            items={filtered()}
            disabled={props.busy}
            remoteFilter
            onQueryChange={setQuery}
            onOpenChange={(open) => {
              if (!open) setQuery("");
            }}
            searchPlaceholder={t("settings.models.default.search")}
            emptyLabel={(value) => t("settings.models.default.empty", { query: value.trim() })}
            minWidth={width()}
            maxWidth={width()}
          />
        </Show>
      </Show>
      <Show when={!model() && props.admin && !alternative()}>
        <p class="model-default-card__hint">{t("settings.models.default.none.text")}</p>
      </Show>
      <Show when={model() && props.thinking}>
        {(level) => (
          <p class="model-default-card__hint">
            {t("settings.models.default.thinking", { level: t(`level.${level()}`) })}
          </p>
        )}
      </Show>
    </section>
  );
}
