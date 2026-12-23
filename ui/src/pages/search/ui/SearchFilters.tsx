import { createEffect, createMemo, createSignal, createUniqueId, For, Show } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type { BoardView, Bot, Group } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { createMediaQuery, createNarrowViewport, moveFocusFrom } from "@/shared/lib/interaction";
import { createHistoryDialog } from "@/shared/lib/navigation";
import { Select } from "@/shared/ui/Field";
import FilterChip from "@/shared/ui/FilterChip";
import Icon, { type IconName } from "@/shared/ui/Icon";
import Popover from "@/shared/ui/Popover";
import SearchInput from "@/shared/ui/SearchInput";
import "./SearchFilters.css";

// The one time window a search reads: all time, or the last day, week, or
// month. The surface above converts the window to the Space's lower bound.
const RANGES = ["any", "day", "week", "month"] as const;
export type SearchRange = (typeof RANGES)[number];

const RANGE_LABELS: Record<SearchRange, MessageKey> = {
  any: "search.filter.any",
  day: "search.filter.day",
  week: "search.filter.week",
  month: "search.filter.month",
};

// The single mutually-exclusive narrowing: everything, one Bot, one Group, or
// one Board.
type ScopeKind = "bot" | "group" | "board";

const SCOPE_KINDS: readonly ScopeKind[] = ["bot", "group", "board"];

const KIND_LABELS: Record<ScopeKind, MessageKey> = {
  bot: "search.kind.bot",
  group: "search.kind.group",
  board: "search.kind.board",
};

interface ScopeOption {
  value: string;
  name: string;
  kind: ScopeKind | "all";
  picture?: Bot["picture"];
}

const ALL_SCOPE: ScopeOption = { value: "all", name: "", kind: "all" };

function kindIcon(kind: ScopeOption["kind"]): IconName {
  if (kind === "group") return "users";
  if (kind === "board") return "columns";
  return "message";
}

export interface SearchFiltersBarProps {
  bots: Bot[];
  groups: Group[];
  boards: BoardView[];
  // "all", "bot:<id>", "group:<id>", or "board:<id>".
  scope: string;
  range: SearchRange;
  fileOnly: boolean;
  onScope: (value: string) => void;
  onRange: (value: SearchRange) => void;
  onFileOnly: (value: boolean) => void;
}

// One row in the scope list. The all-scopes row keeps the mark slot empty so
// every name starts on one line without drawing an empty tile.
function ScopeOptionRow(props: {
  id: string;
  option: ScopeOption;
  selected: boolean;
  active: boolean;
  onPick: () => void;
  onHover: () => void;
}) {
  return (
    <button
      type="button"
      id={props.id}
      class="search__scope-option"
      role="option"
      tabindex={-1}
      data-scope={props.option.value}
      aria-selected={props.selected ? "true" : "false"}
      data-active={props.active ? "true" : undefined}
      onMouseDown={(event) => event.preventDefault()}
      onMouseMove={() => props.onHover()}
      onClick={() => props.onPick()}
    >
      <span class="search__scope-mark" aria-hidden="true">
        <Show when={props.option.kind !== "all"}>
          <Show
            when={props.option.kind === "bot"}
            fallback={<Icon name={kindIcon(props.option.kind)} size="sm" />}
          >
            <BotAvatar name={props.option.name} picture={props.option.picture} size="sm" />
          </Show>
        </Show>
      </span>
      <span class="search__scope-name">
        {props.option.kind === "all" ? t("search.scope.all") : props.option.name}
      </span>
      <Show when={props.selected}>
        <Icon name="check" size="sm" class="search__scope-check" />
      </Show>
    </button>
  );
}

export default function SearchFiltersBar(props: SearchFiltersBarProps) {
  const uid = createUniqueId();
  const narrow = createNarrowViewport();
  const coarse = createMediaQuery("(pointer: coarse)");
  const [query, setQuery] = createSignal("");
  const [activeValue, setActiveValue] = createSignal<string | null>(null);
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
  let filterInput: HTMLInputElement | undefined;
  // A desktop picker opens in place; a phone gives the scope menu one history
  // step so its system Back closes the picker before the search.
  let restoreFocusOnClose = false;
  const scopeDialog = createHistoryDialog({
    isMobile: narrow,
    key: "SearchScope",
    onClose: () => {
      setQuery("");
      setActiveValue(null);
      if (!restoreFocusOnClose) return;
      restoreFocusOnClose = false;
      anchor()?.focus({ preventScroll: true });
    },
  });
  const open = scopeDialog.open;

  const choices = createMemo<ScopeOption[]>(() => [
    ...props.bots.map((bot) => ({
      value: `bot:${bot.id}`,
      name: bot.name,
      kind: "bot" as const,
      picture: bot.picture,
    })),
    ...props.groups.map((group) => ({
      value: `group:${group.id}`,
      name: group.name,
      kind: "group" as const,
    })),
    ...props.boards.map((board) => ({
      value: `board:${board.board}`,
      name: board.name,
      kind: "board" as const,
    })),
  ]);

  const selected = createMemo(() => choices().find((choice) => choice.value === props.scope));
  const needle = () => query().trim().toLowerCase();

  const groups = createMemo(() => {
    const text = needle();
    return SCOPE_KINDS.map((kind) => ({
      kind,
      choices: choices().filter(
        (choice) =>
          choice.kind === kind && (text === "" || choice.name.toLowerCase().includes(text)),
      ),
    })).filter((group) => group.choices.length > 0);
  });

  // The keyboard walks one flat list: the all-scope option first when nothing
  // is typed, then the matching Bots, Groups, and Boards.
  const options = createMemo<ScopeOption[]>(() => {
    const list: ScopeOption[] = [];
    if (needle() === "") list.push(ALL_SCOPE);
    for (const group of groups()) list.push(...group.choices);
    return list;
  });

  const optionId = (value: string) => `${uid}-option-${encodeURIComponent(value)}`;
  const activeOption = createMemo(() => {
    const list = options();
    const wanted = activeValue();
    return list.find((option) => option.value === wanted) ?? list[0];
  });
  const activeOptionId = () => {
    const option = activeOption();
    return option === undefined ? undefined : optionId(option.value);
  };

  // A long list scrolls the highlighted option into view without moving focus
  // out of the filter field.
  createEffect(
    () => (open() ? activeOptionId() : undefined),
    (id) => {
      if (id === undefined) return;
      queueMicrotask(() => document.getElementById(id)?.scrollIntoView?.({ block: "nearest" }));
    },
  );

  // Opening lands the keyboard in the filter field on a desktop; a phone's tap
  // must not raise its keyboard over the list it just opened.
  createEffect(
    () => open(),
    (isOpen) => {
      if (!isOpen) return;
      queueMicrotask(() => {
        if (open() && !coarse()) filterInput?.focus({ preventScroll: true });
      });
    },
  );

  function openMenu(): void {
    if (open()) return;
    restoreFocusOnClose = false;
    setQuery("");
    setActiveValue(props.scope);
    scopeDialog.show();
  }

  function closeMenu(restoreFocus: boolean): void {
    restoreFocusOnClose = restoreFocus;
    scopeDialog.close();
  }

  function toggleMenu(): void {
    if (open()) closeMenu(true);
    else openMenu();
  }

  function onPopoverClose(reason?: "escape" | "outside"): void {
    closeMenu(reason === "escape");
  }

  function moveActive(delta: 1 | -1): void {
    const list = options();
    const active = activeOption();
    if (active === undefined) return;
    const next = (list.indexOf(active) + delta + list.length) % list.length;
    setActiveValue(list[next]?.value ?? null);
  }

  function pick(option: ScopeOption): void {
    props.onScope(option.value);
    closeMenu(true);
  }

  function onFilterKeyDown(event: KeyboardEvent): void {
    if (event.isComposing || event.keyCode === 229) return;
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    if (event.key === "Escape") {
      // Escape closes this sublayer before the surrounding search sees it, so
      // the typed words and the search stay as they were.
      event.preventDefault();
      event.stopPropagation();
      closeMenu(true);
      return;
    }
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      moveActive(event.key === "ArrowDown" ? 1 : -1);
      return;
    }
    if (event.key === "Home" || event.key === "End") {
      const list = options();
      if (list.length === 0) return;
      event.preventDefault();
      const edge = event.key === "Home" ? list[0] : list[list.length - 1];
      setActiveValue(edge?.value ?? null);
      return;
    }
    if (event.key === "Enter") {
      const option = activeOption();
      if (option === undefined) return;
      event.preventDefault();
      pick(option);
    }
  }

  const triggerLabel = () => selected()?.name ?? t("search.scope");
  const triggerValue = () => selected()?.name ?? t("search.scope.all");

  return (
    // biome-ignore lint/a11y/useSemanticElements: the filter row is a set of chip controls, not a form fieldset.
    <div class="search__filters" id="search-filters" role="group" aria-label={t("search.filters")}>
      <button
        ref={setAnchor}
        id="search-scope"
        class={["search__select", selected() === undefined ? "" : "is-active"]
          .filter(Boolean)
          .join(" ")}
        type="button"
        aria-haspopup="dialog"
        aria-expanded={open() ? "true" : "false"}
        aria-controls={open() ? "search-scope-menu" : undefined}
        aria-label={t("search.scope.label", { scope: triggerValue() })}
        onClick={toggleMenu}
      >
        <span class="search__select-label">{triggerLabel()}</span>
        <Icon name="chevron-down" size="sm" class="search__select-caret" />
      </button>
      <FilterChip active={props.fileOnly} onClick={() => props.onFileOnly(!props.fileOnly)}>
        <Icon name="paperclip" size="sm" />
        {t("search.filter.file")}
      </FilterChip>
      <Select
        id="search-range"
        class={["search__select", props.range === "any" ? "" : "is-active"]
          .filter(Boolean)
          .join(" ")}
        ariaLabel={t("search.filter.range")}
        value={props.range === "any" ? "" : props.range}
        onChange={(event) => {
          const value = event.currentTarget.value;
          if (value === "any") {
            // The all-time option clears the window and returns the chip to
            // its quiet "Time" label.
            event.currentTarget.value = "";
            props.onRange("any");
            return;
          }
          if (value === "day" || value === "week" || value === "month") {
            props.onRange(value);
          }
        }}
      >
        <option value="" hidden>
          {t("search.filter.range")}
        </option>
        <For each={RANGES}>
          {(known) => <option value={known}>{t(RANGE_LABELS[known])}</option>}
        </For>
      </Select>
      <Popover
        anchor={anchor()}
        open={open()}
        onClose={onPopoverClose}
        onKeyDown={(event) => {
          if (event.key !== "Tab" || event.isComposing) return;
          // The portal is at the end of the document. Continue beside the
          // trigger rather than tabbing out of the search dialog.
          event.preventDefault();
          closeMenu(false);
          const trigger = anchor();
          if (trigger) moveFocusFrom(trigger, event.shiftKey);
        }}
        align="start"
        minWidth={280}
        maxWidth={360}
        role="dialog"
        label={t("search.scope")}
        id="search-scope-menu"
        class="search__scope-popover"
      >
        <SearchInput
          ref={(element) => {
            filterInput = element;
          }}
          id="search-scope-filter"
          value={query()}
          onInput={(value) => {
            setQuery(value);
            setActiveValue(null);
          }}
          onKeyDown={onFilterKeyDown}
          placeholder={t("search.scope.find")}
          ariaLabel={t("search.scope.find")}
          clearLabel={t("search.scope.clear")}
          role="combobox"
          ariaExpanded={options().length > 0}
          ariaControls={options().length > 0 ? "search-scope-list" : undefined}
          ariaActiveDescendant={activeOptionId()}
          ariaAutocomplete="list"
        />
        <Show
          when={options().length > 0}
          fallback={
            <p class="search__scope-empty" role="status">
              {t("search.scope.empty")}
            </p>
          }
        >
          <div
            class="search__scope-list"
            id="search-scope-list"
            role="listbox"
            aria-label={t("search.scope")}
          >
            <Show when={needle() === ""}>
              <ScopeOptionRow
                id={optionId(ALL_SCOPE.value)}
                option={ALL_SCOPE}
                selected={props.scope === ALL_SCOPE.value}
                active={activeOption()?.value === ALL_SCOPE.value}
                onPick={() => pick(ALL_SCOPE)}
                onHover={() => setActiveValue(ALL_SCOPE.value)}
              />
            </Show>
            <For each={groups()}>
              {(group) => (
                // biome-ignore lint/a11y/useSemanticElements: a listbox groups its options with role="group", not a fieldset.
                <div
                  class="search__scope-group"
                  role="group"
                  aria-label={t(KIND_LABELS[group.kind])}
                >
                  <div class="search__scope-heading">{t(KIND_LABELS[group.kind])}</div>
                  <For each={group.choices}>
                    {(choice) => (
                      <ScopeOptionRow
                        id={optionId(choice.value)}
                        option={choice}
                        selected={props.scope === choice.value}
                        active={activeOption()?.value === choice.value}
                        onPick={() => pick(choice)}
                        onHover={() => setActiveValue(choice.value)}
                      />
                    )}
                  </For>
                </div>
              )}
            </For>
          </div>
        </Show>
      </Popover>
    </div>
  );
}
