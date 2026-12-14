import { createEffect, createMemo, createSignal, For, Show } from "solid-js";

import { locale, t } from "@/shared/i18n";
import {
  listTimeZones,
  setTimeZonePreference,
  systemTimeZone,
  type TimeZoneOption,
  timeZoneOffsetLabel,
  timeZonePreference,
} from "@/shared/lib/timeZone";
import Icon from "@/shared/ui/Icon";
import Popover from "@/shared/ui/Popover";
import SearchInput from "@/shared/ui/SearchInput";
import "./TimeZonePicker.css";

type Choice = { kind: "system" } | { kind: "zone"; option: TimeZoneOption };

// A searchable time-zone picker: the trigger names the pinned zone or the
// system's current one, and the popover offers Follow system above every
// supported IANA zone, filtered as the reader types and driven from the
// keyboard.
export default function TimeZonePicker() {
  const [open, setOpen] = createSignal(false);
  const [query, setQuery] = createSignal("");
  const [active, setActive] = createSignal(-1);
  let trigger: HTMLButtonElement | undefined;
  let searchInput: HTMLInputElement | undefined;
  let list: HTMLDivElement | undefined;

  // The trigger only names the chosen or system zone, so the full list is
  // built once the popover opens rather than when Settings first paints.
  const options = createMemo(() => (open() ? listTimeZones(locale()) : []));
  const systemZone = () => systemTimeZone();
  const formatZoneWithOffset = (id: string): string => {
    const offset = timeZoneOffsetLabel(id);
    return offset === null ? id : `${id} · ${offset}`;
  };
  const systemLabel = () => formatZoneWithOffset(systemZone());

  const preference = () => timeZonePreference();
  const triggerLabel = () =>
    preference() === "system"
      ? t("settings.preferences.timeZone.followSystem", { zone: systemLabel() })
      : formatZoneWithOffset(preference());

  const needle = () => query().trim().toLowerCase();
  // The follow row answers the words a reader would type for it, and the
  // system zone so searching the current zone still offers the default.
  const followText = () =>
    [
      t("settings.preferences.timeZone.follow"),
      t("settings.preferences.timeZone.systemSearch"),
      systemLabel(),
      "system",
      "follow",
    ]
      .join(" ")
      .toLowerCase();
  const followVisible = () => needle() === "" || followText().includes(needle());
  const filtered = () =>
    needle() === ""
      ? options()
      : options().filter((option) => option.searchText.includes(needle()));
  const choices = createMemo<Choice[]>(() => [
    ...(followVisible() ? [{ kind: "system" as const }] : []),
    ...filtered().map((option) => ({ kind: "zone" as const, option })),
  ]);
  const activeChoice = (): Choice | undefined => {
    const index = active();
    return index >= 0 ? choices()[index] : undefined;
  };

  createEffect(
    () => open(),
    (isOpen) => {
      if (!isOpen) return;
      setQuery("");
      setActive(-1);
      // Runs after the portal mounts and the popover claims the dialog's
      // focus owner, so the dialog trap accepts the search field.
      queueMicrotask(() => searchInput?.focus());
    },
  );

  function close(restoreFocus: boolean) {
    setOpen(false);
    setQuery("");
    setActive(-1);
    if (restoreFocus) queueMicrotask(() => trigger?.focus());
  }

  function choose(choice: Choice) {
    setTimeZonePreference(choice.kind === "system" ? "system" : choice.option.id);
    close(true);
  }

  function move(delta: number) {
    const count = choices().length;
    if (count === 0) return;
    const current = active();
    const next = current < 0 ? (delta > 0 ? 0 : count - 1) : (current + delta + count) % count;
    setActive(next);
    queueMicrotask(() => {
      list?.querySelector<HTMLElement>('[data-active="true"]')?.scrollIntoView?.({
        block: "nearest",
      });
    });
  }

  function onKeyDown(event: KeyboardEvent) {
    // An input method owns keys while it composes; Escape cancels the
    // candidate list and Enter confirms the composition, so neither may clear
    // the search, close the picker, or select the highlighted zone.
    if (event.isComposing || event.keyCode === 229) return;
    // A non-empty search clears on its own Escape and stops the event before
    // it reaches this panel; when focus sits on a row, the same first Escape
    // clears here and the next one closes the picker.
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      if (query() !== "") {
        setQuery("");
        setActive(-1);
        queueMicrotask(() => searchInput?.focus());
        return;
      }
      close(true);
      return;
    }
    // A row reached by pointer keeps its native Enter behavior.
    if (event.target !== searchInput) return;
    if (event.key === "ArrowDown") {
      event.preventDefault();
      move(1);
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      move(-1);
      return;
    }
    if (event.key !== "Enter") return;
    const choice = activeChoice();
    if (!choice) return;
    event.preventDefault();
    choose(choice);
  }

  return (
    <div class="time-zone-picker">
      <button
        ref={trigger}
        class="input time-zone-picker__trigger"
        type="button"
        aria-label={t("settings.preferences.timeZone")}
        aria-haspopup="dialog"
        aria-expanded={open() ? "true" : "false"}
        onClick={() => setOpen(!open())}
      >
        <span class="time-zone-picker__value">{triggerLabel()}</span>
        <Icon name="chevron-down" size="sm" class="time-zone-picker__caret" />
      </button>
      <Popover
        anchor={trigger}
        open={open()}
        onClose={() => {
          const focusedInside =
            document.activeElement === searchInput ||
            Boolean(list?.contains(document.activeElement));
          close(focusedInside);
        }}
        align="end"
        minWidth={320}
        maxWidth={420}
        role="dialog"
        label={t("settings.preferences.timeZone")}
        class="time-zone-picker__popover"
        onKeyDown={onKeyDown}
      >
        <SearchInput
          size="sm"
          value={query()}
          onInput={(value) => {
            setQuery(value);
            setActive(-1);
          }}
          ref={(element) => {
            searchInput = element;
          }}
          placeholder={t("settings.preferences.timeZone.search")}
          ariaLabel={t("settings.preferences.timeZone.search")}
        />
        <div
          ref={list}
          class="time-zone-picker__list"
          role="listbox"
          aria-label={t("settings.preferences.timeZone")}
        >
          <Show when={followVisible()}>
            <button
              class="time-zone-picker__option"
              type="button"
              role="option"
              aria-selected={preference() === "system" ? "true" : "false"}
              data-active={activeChoice()?.kind === "system" ? "true" : undefined}
              onClick={() => choose({ kind: "system" })}
            >
              <span class="time-zone-picker__text">
                <span class="time-zone-picker__id">
                  {t("settings.preferences.timeZone.follow")}
                </span>
                <span class="time-zone-picker__local">{systemLabel()}</span>
              </span>
              <Show when={preference() === "system"}>
                <Icon name="check" size="sm" class="time-zone-picker__check" />
              </Show>
            </button>
          </Show>
          <For each={filtered()}>
            {(option, index) => {
              const choiceIndex = () => (followVisible() ? 1 : 0) + index();
              return (
                <button
                  class="time-zone-picker__option"
                  type="button"
                  role="option"
                  aria-selected={preference() === option.id ? "true" : "false"}
                  data-active={active() === choiceIndex() ? "true" : undefined}
                  onClick={() => choose({ kind: "zone", option })}
                >
                  <span class="time-zone-picker__text">
                    <span class="time-zone-picker__id">{option.id}</span>
                    <Show when={option.localizedName !== ""}>
                      <span class="time-zone-picker__local">{option.localizedName}</span>
                    </Show>
                  </span>
                  <span class="time-zone-picker__offset">{option.offsetLabel}</span>
                  <Show when={preference() === option.id}>
                    <Icon name="check" size="sm" class="time-zone-picker__check" />
                  </Show>
                </button>
              );
            }}
          </For>
        </div>
        <Show when={needle() !== "" && choices().length === 0}>
          <p class="time-zone-picker__empty" role="status">
            {t("search.empty", { query: query().trim() })}
          </p>
        </Show>
      </Popover>
    </div>
  );
}
