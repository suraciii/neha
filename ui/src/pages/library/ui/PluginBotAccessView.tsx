import { createEffect, createSignal, createUniqueId, For, Show } from "solid-js";
import type { Bot, PackageView } from "@/shared/api";
import { t } from "@/shared/i18n";
import { botDisplayName } from "@/shared/lib/computers";
import Banner from "@/shared/ui/Banner";
import BotAvatar from "@/shared/ui/BotAvatar";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import SearchInput from "@/shared/ui/SearchInput";
import Switch from "@/shared/ui/Switch";
import { botUsesWholePackage } from "../model/selectors";
import "./PluginBotAccessView.css";

export interface PluginBotAccessViewProps {
  package: PackageView;
  /** The reader's own Bots, in roster order. */
  bots: Bot[];
  /** Every Bot in the Space, for unique display names. */
  allBots: Bot[];
  busy: boolean;
  error: string | null;
  onSet: (bot: string, enabled: boolean) => Promise<boolean>;
  onEnableAll: () => Promise<boolean>;
}

function botName(bot: Bot, allBots: Bot[]): string {
  return botDisplayName(bot, allBots, []);
}

// The same-level Bot assignment page: only the reader's own Bots, one instant
// whole-package switch per Bot, and Enable all for the missing ones. The page
// writes nothing on open and never carries a second status line beside the
// switch; a refused write rereads the authoritative lists in the library
// model, so a succeeded row stays on and the banner's Try again retries.
export default function PluginBotAccessView(props: PluginBotAccessViewProps) {
  const [query, setQuery] = createSignal("");
  const [overrides, setOverrides] = createSignal<Record<string, boolean>>({});
  const [failed, setFailed] = createSignal<(() => Promise<boolean>) | null>(null);
  let searchInput: HTMLInputElement | undefined;

  createEffect(
    () => props.bots,
    () => {
      setOverrides({});
    },
  );

  const enabled = (bot: Bot) => overrides()[bot.id] ?? botUsesWholePackage(bot, props.package);
  const filtered = () => {
    const needle = query().trim().toLowerCase();
    if (needle === "") return props.bots;
    return props.bots.filter((bot) => botName(bot, props.allBots).toLowerCase().includes(needle));
  };
  const missing = () => props.bots.some((bot) => !botUsesWholePackage(bot, props.package));
  const showAll = () => props.bots.length > 1 && query().trim() === "" && missing();

  function clearSearch() {
    setQuery("");
    queueMicrotask(() => searchInput?.focus());
  }

  async function attempt(action: () => Promise<boolean>): Promise<void> {
    setFailed(() => action);
    const saved = await action().catch(() => false);
    if (saved) setFailed(null);
  }

  async function setBot(bot: Bot, next: boolean): Promise<void> {
    if (props.busy) return;
    setOverrides((current) => ({ ...current, [bot.id]: next }));
    const action = async () => {
      setOverrides((current) => ({ ...current, [bot.id]: next }));
      return props.onSet(bot.id, next);
    };
    setFailed(() => action);
    const saved = await props.onSet(bot.id, next).catch(() => false);
    if (saved) {
      setFailed(null);
    } else {
      setOverrides((current) => {
        const nextOverrides = { ...current };
        delete nextOverrides[bot.id];
        return nextOverrides;
      });
    }
  }

  async function retry(): Promise<void> {
    const action = failed();
    if (action === null) return;
    await attempt(action);
  }

  return (
    <div class="library package-bots" data-bot-access>
      <div class="package-bots__head">
        <h1>{t("plugins.bots.access")}</h1>
        <Show when={showAll()}>
          <Button
            variant="link"
            size="sm"
            class="package-bots__all"
            disabled={props.busy}
            onClick={() => void attempt(props.onEnableAll)}
          >
            {t("plugins.bots.enableAll")}
          </Button>
        </Show>
      </div>

      <Show when={props.error}>
        {(message) => (
          <Banner
            tone="error"
            role="alert"
            action={
              <Show when={failed() !== null}>
                <Button
                  variant="quiet"
                  size="sm"
                  disabled={props.busy}
                  onClick={() => void retry()}
                >
                  {t("common.retry")}
                </Button>
              </Show>
            }
          >
            {message()}
          </Banner>
        )}
      </Show>

      <Show
        when={props.bots.length > 0}
        fallback={
          <div class="package-bots__none" data-bots-none>
            <p class="package-bots__none-title">{t("plugins.bots.noneOwned")}</p>
            <p class="muted">{t("plugins.bots.noneHint")}</p>
          </div>
        }
      >
        <Show when={props.bots.length > 7}>
          <div class="package-bots__search">
            <SearchInput
              ref={(element) => {
                searchInput = element;
              }}
              name="bots_search"
              spellcheck={false}
              ariaLabel={t("plugins.bots.search")}
              placeholder={t("plugins.bots.search")}
              clearLabel={t("common.clearSearch")}
              value={query()}
              onInput={setQuery}
            />
          </div>
        </Show>
        <Show
          when={filtered().length > 0}
          fallback={
            <EmptyState
              class="package-bots__empty"
              size="sm"
              align="start"
              live
              title={t("plugins.bots.noMatch")}
              action={
                <Button variant="quiet" size="sm" onClick={clearSearch}>
                  {t("common.clearSearch")}
                </Button>
              }
            />
          }
        >
          <fieldset class="package-bots__list" aria-label={t("plugins.bots.access")}>
            <For each={filtered()}>
              {(bot) => {
                const switchId = createUniqueId();
                return (
                  <label class="package-bot" for={switchId} data-plugin-bot={bot.id}>
                    <BotAvatar name={bot.name} picture={bot.picture} size="sm" />
                    <span class="package-bot__name">{botName(bot, props.allBots)}</span>
                    <Switch
                      embedded
                      id={switchId}
                      class="package-bot__switch"
                      checked={enabled(bot)}
                      disabled={props.busy}
                      ariaLabel={t("plugins.bots.switch", { name: botName(bot, props.allBots) })}
                      onChange={(next) => void setBot(bot, next)}
                    />
                  </label>
                );
              }}
            </For>
          </fieldset>
        </Show>
      </Show>
    </div>
  );
}
