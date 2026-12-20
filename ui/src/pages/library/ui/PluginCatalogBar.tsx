import { createSignal, For, onCleanup } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";
import SearchInput from "@/shared/ui/SearchInput";
import type { PluginsTab } from "../model/library";
import "./PluginCatalogBar.css";

export interface CatalogFilterOption {
  value: string;
  label: string;
}

export interface PluginCatalogBarProps {
  tab: PluginsTab;
  onTab: (tab: PluginsTab) => void;
  query: string;
  onQuery: (query: string) => void;
  searchName: string;
  searchPlaceholder: string;
  filterLabel: string;
  filterValue: string;
  filterOptions: CatalogFilterOption[];
  onFilterValue: (value: string) => void;
  filterButtonLabel: string;
}

// The one toolbar every Plugins list shares: a full-width search field, the
// Discover/Installed tabs on the left, and the tab's own filter on the right.
// The search never sends a query anywhere by itself, and `/` focuses it while
// the Plugins surface owns the keyboard.
export default function PluginCatalogBar(props: PluginCatalogBarProps) {
  let searchInput: HTMLInputElement | undefined;
  let root: HTMLDivElement | undefined;
  let filterTrigger: HTMLButtonElement | undefined;
  const [filterOpen, setFilterOpen] = createSignal(false);
  const filterActive = () => props.filterValue !== props.filterOptions[0]?.value;

  const onShortcut = (event: KeyboardEvent) => {
    if (event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
    if (event.key !== "/" || event.metaKey || event.ctrlKey || event.altKey) return;
    const active = document.activeElement;
    const surface = root?.closest<HTMLElement>("[data-focus-owner]") ?? root;
    const ownsFocus =
      active === null ||
      active === document.body ||
      active === document.documentElement ||
      surface?.contains(active);
    if (!ownsFocus) return;
    if (
      active instanceof HTMLElement &&
      active.closest("input, textarea, select, [contenteditable='true']") !== null
    ) {
      return;
    }
    event.preventDefault();
    searchInput?.focus();
  };
  window.addEventListener("keydown", onShortcut);
  onCleanup(() => window.removeEventListener("keydown", onShortcut));

  function onTabKeyDown(event: KeyboardEvent) {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
    event.preventDefault();
    const next: PluginsTab = props.tab === "discover" ? "added" : "discover";
    props.onTab(next);
    queueMicrotask(() => {
      root?.querySelector<HTMLButtonElement>(`[data-plugins-tab-button="${next}"]`)?.focus();
    });
  }

  return (
    <div
      ref={(element) => {
        root = element;
      }}
      class="catalog__bar"
    >
      <SearchInput
        ref={(element) => {
          searchInput = element;
        }}
        class="catalog__search"
        name={props.searchName}
        spellcheck={false}
        ariaLabel={props.searchPlaceholder}
        placeholder={props.searchPlaceholder}
        clearLabel={t("browse.search.clear")}
        shortcut="/"
        value={props.query}
        onInput={props.onQuery}
      />
      <div class="catalog__tabs">
        <div
          class="tab-bar catalog__tab-bar"
          role="tablist"
          aria-label={t("plugins.tabs")}
          onKeyDown={onTabKeyDown}
        >
          <button
            type="button"
            role="tab"
            class="tab-pill"
            aria-selected={props.tab === "discover" ? "true" : "false"}
            tabindex={props.tab === "discover" ? 0 : -1}
            data-plugins-tab-button="discover"
            onClick={() => props.onTab("discover")}
          >
            {t("plugins.tab.discover")}
          </button>
          <button
            type="button"
            role="tab"
            class="tab-pill"
            aria-selected={props.tab === "added" ? "true" : "false"}
            tabindex={props.tab === "added" ? 0 : -1}
            data-plugins-tab-button="added"
            onClick={() => props.onTab("added")}
          >
            {t("plugins.tab.added")}
          </button>
        </div>
        <button
          ref={(element) => {
            filterTrigger = element;
          }}
          type="button"
          class={`browse__filter${filterActive() ? " has-filter" : ""}`}
          data-plugins-filter=""
          aria-haspopup="menu"
          aria-expanded={filterOpen() ? "true" : "false"}
          aria-label={props.filterLabel}
          onClick={() => setFilterOpen((open) => !open)}
        >
          <span>{props.filterButtonLabel}</span>
          <Icon name="chevron-down" size="sm" />
        </button>
        <MenuPanel
          anchor={filterTrigger}
          open={filterOpen()}
          label={props.filterLabel}
          onClose={() => setFilterOpen(false)}
          align="end"
          minWidth={180}
          maxWidth={280}
        >
          <For each={props.filterOptions}>
            {(option) => (
              <MenuItem
                label={option.label}
                iconEnd={option.value === props.filterValue ? "check" : undefined}
                data-selected={option.value === props.filterValue ? "true" : undefined}
                onSelect={() => props.onFilterValue(option.value)}
              />
            )}
          </For>
        </MenuPanel>
      </div>
    </div>
  );
}
