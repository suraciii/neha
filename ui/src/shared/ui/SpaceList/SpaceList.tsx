import { Dynamic } from "@solidjs/web";
import { createEffect, createMemo, createSignal, createUniqueId, For, Show } from "solid-js";
import { type SpaceEntry, spaceInitial } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import "./SpaceList.css";

interface SpaceListProps {
  spaces: SpaceEntry[];
  // The launcher's full-width list, or the picker's compact one. The picker
  // carries the row actions; both keep the same rows.
  variant?: "full" | "compact";
  // Opening one Space: the picker selects it, and the launcher opens it.
  onOpen: (entry: SpaceEntry) => void;
  // Renaming and removing are the picker's jobs. A list that passes neither
  // shows rows that only open.
  renaming?: string | null;
  removing?: string | null;
  // The Space that is on its way, so its row cannot be used twice.
  busy?: string | null;
  onStartRename?: (entry: SpaceEntry) => void;
  onCancelRename?: () => void;
  onRename?: (entry: SpaceEntry, label: string) => void;
  onStartRemove?: (entry: SpaceEntry) => void;
  onCancelRemove?: () => void;
  onRemove?: (entry: SpaceEntry) => void | Promise<void>;
}

// The rows both trusted pages show: one mark, the Space's name over its host,
// and what the Space wants — the waits it holds, or that it is offline. The
// picker adds the two row actions; the launcher leaves them out.
export default function SpaceList(props: SpaceListProps) {
  let list: HTMLUListElement | undefined;
  // The label being typed while a row is renamed.
  const [draft, setDraft] = createSignal("");
  let renameInput: HTMLInputElement | undefined;

  const compact = () => (props.variant ?? "full") === "compact";
  const withActions = () => props.onStartRename !== undefined || props.onStartRemove !== undefined;
  const nameOf = (entry: SpaceEntry) => entry.label.trim() || entry.host;
  // Whether this machine is the Space's Local Computer: the bundled Local
  // Space, and every remote Space this machine was added to.
  const servedHere = (entry: SpaceEntry) => entry.thisComputer === true;
  const computerOffline = (entry: SpaceEntry) => entry.computerOnline === false;
  // The marker speaks the relationship in words for a remote Space. The Local
  // Space already carries "This computer" as its own name, so its marker stays
  // a quiet dot and keeps the words for assistive tech and the tooltip.
  const computerLabel = (entry: SpaceEntry) =>
    computerOffline(entry)
      ? `${t("settings.computers.thisComputer")} · ${t("spaces.offline")}`
      : t("settings.computers.thisComputer");
  // The row's own "Offline" already says the Space cannot be reached; the
  // marker only adds the computer's state when the Space itself answers.
  const computerOfflineInRow = (entry: SpaceEntry) => computerOffline(entry) && entry.online;
  const groupId = createUniqueId();
  // Keep the established Local-first order. A lone kind needs no heading: the
  // rows already say where they live, and the launcher's empty state stays clear.
  const groups = createMemo(() => {
    const local = props.spaces.filter((entry) => entry.kind === "local");
    const remote = props.spaces.filter((entry) => entry.kind === "remote");
    if (local.length === 0 || remote.length === 0) return [];
    return [
      { kind: "local", title: "spaces.group.local" as const, entries: local },
      { kind: "remote", title: "spaces.group.hosted" as const, entries: remote },
    ];
  });

  // The buttons the arrow keys move between, in the list's order.
  function openButtons(): HTMLButtonElement[] {
    return Array.from(list?.querySelectorAll<HTMLButtonElement>(".spacelist__open") ?? []);
  }

  function openButtonOf(key: string): HTMLButtonElement | undefined {
    return openButtons().find((button) => button.dataset.spaceKey === key);
  }

  // ↓ and ↑ move between the rows. Enter and Space are the row's own press, so
  // the list leaves them to the button; the arrows are the one gesture a list
  // owes a keyboard reader. A field or a confirmation inside a row keeps them.
  function onKeyDown(event: KeyboardEvent) {
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    const rows = openButtons();
    if (rows.length === 0) return;
    const at = rows.indexOf(document.activeElement as HTMLButtonElement);
    if (at === -1) return;
    event.preventDefault();
    const step = event.key === "ArrowDown" ? 1 : -1;
    rows[(at + step + rows.length) % rows.length]?.focus();
  }

  // A row that swaps its body for a field or a confirmation takes the focus it
  // opens; closing it gives the focus back to the row. The roster's account menu
  // moves its focus the same way.
  createEffect(
    () => ({ renaming: props.renaming ?? null, removing: props.removing ?? null }),
    (state, previous) => {
      if (state.renaming !== null) {
        renameInput?.focus();
        renameInput?.select();
        return;
      }
      // The removal confirmation replaces the row's own body, so the row's
      // Cancel is where the keyboard lands; the open button takes it back when
      // the confirmation closes.
      if (state.removing !== null) {
        const row = Array.from(list?.querySelectorAll<HTMLElement>(".spacelist__row") ?? []).find(
          (known) => known.dataset.spaceKey === state.removing,
        );
        const cancel = row?.querySelector<HTMLButtonElement>(".inline-confirm .btn--quiet");
        if (cancel) {
          if (typeof requestAnimationFrame === "function") {
            requestAnimationFrame(() => cancel.focus());
          } else {
            setTimeout(() => cancel.focus(), 0);
          }
        }
        return;
      }
      // A row closed its body: the row it belongs to takes the focus back.
      if (previous?.renaming != null) openButtonOf(previous.renaming)?.focus();
      else if (previous?.removing != null) openButtonOf(previous.removing)?.focus();
    },
  );

  function save(entry: SpaceEntry, event: SubmitEvent) {
    event.preventDefault();
    const label = draft().trim() || entry.label;
    if (label === "") return;
    props.onRename?.(entry, label);
  }

  function row(entry: SpaceEntry) {
    const renaming = () => props.renaming === entry.key;
    const removing = () => props.removing === entry.key;
    return (
      <li class={`spacelist__row${entry.active ? " is-active" : ""}`} data-space-key={entry.key}>
        <Show
          when={!renaming()}
          fallback={
            <form class="spacelist__rename" onSubmit={(event) => save(entry, event)}>
              <input
                class="input spacelist__rename-input"
                type="text"
                aria-label={t("spaces.rename.label")}
                value={draft()}
                ref={renameInput}
                onInput={(event) => setDraft(event.currentTarget.value)}
              />
              <button
                class="spacelist__action"
                type="button"
                aria-label={t("common.cancel")}
                title={t("common.cancel")}
                onClick={() => props.onCancelRename?.()}
              >
                <Icon name="x" size="sm" />
              </button>
              <button
                class="spacelist__action"
                type="submit"
                aria-label={t("spaces.rename.save")}
                title={t("spaces.rename.save")}
                disabled={draft().trim() === ""}
              >
                <Icon name="check" size="sm" />
              </button>
            </form>
          }
        >
          <Show
            when={!removing()}
            fallback={
              <InlineConfirm
                armed
                label={t("spaces.remove.action")}
                confirmLabel={t("spaces.remove.action")}
                hint={`${t("spaces.remove.confirm", { label: nameOf(entry) })} ${t("spaces.remove.confirmText")}`}
                disabled={props.busy === entry.key}
                fallback={() => openButtonOf(entry.key)}
                onArm={() => props.onStartRemove?.(entry)}
                onCancel={() => props.onCancelRemove?.()}
                onConfirm={async () => {
                  await props.onRemove?.(entry);
                }}
              />
            }
          >
            <button
              class="spacelist__open"
              type="button"
              data-space-key={entry.key}
              aria-current={entry.active ? "true" : undefined}
              disabled={props.busy === entry.key}
              onClick={() => props.onOpen(entry)}
            >
              <span
                class={`spacemark${entry.active ? " spacemark--current" : ""}`}
                aria-hidden="true"
              >
                {spaceInitial(nameOf(entry))}
              </span>
              <span class="spacelist__text">
                <span class="spacelist__name" title={nameOf(entry)}>
                  {nameOf(entry)}
                </span>
                <Show
                  when={entry.kind === "local"}
                  fallback={
                    <Show when={entry.host !== nameOf(entry)}>
                      <span class="spacelist__host" title={entry.host}>
                        {entry.host}
                      </span>
                    </Show>
                  }
                >
                  <span class="spacelist__host spacelist__host--local">
                    {t("spaces.local.subtitle")}
                  </span>
                </Show>
                <Show when={servedHere(entry)}>
                  <span
                    class={`spacelist__computer${computerOffline(entry) ? " is-offline" : ""}`}
                    title={computerLabel(entry)}
                  >
                    <span class="spacelist__computer-dot" aria-hidden="true" />
                    <Show
                      when={entry.kind !== "local"}
                      fallback={
                        <>
                          <span class="sr-only">{t("settings.computers.thisComputer")}</span>{" "}
                          <Show when={computerOfflineInRow(entry)}>
                            <span class="spacelist__computer-offline">{t("spaces.offline")}</span>
                          </Show>
                        </>
                      }
                    >
                      <span class="spacelist__computer-label">
                        {t("settings.computers.thisComputer")}
                        <Show when={computerOfflineInRow(entry)}>
                          <span class="spacelist__computer-offline"> · {t("spaces.offline")}</span>
                        </Show>
                      </span>
                    </Show>
                  </span>
                </Show>
                <Show when={!entry.online || entry.waiting > 0}>
                  <Show
                    when={entry.online}
                    fallback={<span class="spacelist__offline">{t("spaces.offline")}</span>}
                  >
                    <span class="spacelist__waiting">
                      {t("spaces.waiting", { count: entry.waiting })}
                    </span>
                  </Show>
                </Show>
              </span>
              <Show when={compact() && entry.active}>
                <Icon name="check" />
              </Show>
            </button>
            {/* The Local Space is this app's own: it offers neither
                      Rename nor Remove, because neither can apply to it. */}
            <Show when={compact() && withActions() && entry.kind === "remote"}>
              <span class="spacelist__actions">
                <Show when={props.onStartRename}>
                  <button
                    class="spacelist__action"
                    type="button"
                    aria-label={t("spaces.rename.aria", { label: nameOf(entry) })}
                    title={t("spaces.rename")}
                    onClick={() => {
                      setDraft(entry.label);
                      props.onStartRename?.(entry);
                    }}
                  >
                    <Icon name="edit" size="sm" />
                  </button>
                </Show>
                <Show when={props.onStartRemove}>
                  <button
                    class="spacelist__action spacelist__action--danger"
                    type="button"
                    aria-label={t("spaces.remove.aria", { label: nameOf(entry) })}
                    title={t("spaces.remove")}
                    onClick={() => props.onStartRemove?.(entry)}
                  >
                    <Icon name="trash" size="sm" />
                  </button>
                </Show>
              </span>
            </Show>
          </Show>
        </Show>
      </li>
    );
  }

  return (
    <ul
      class={`spacelist${compact() ? " spacelist--compact" : ""}`}
      aria-label={t("spaces.list")}
      ref={list}
      onKeyDown={onKeyDown}
    >
      <Show when={groups().length > 0} fallback={<For each={props.spaces}>{row}</For>}>
        <For each={groups()}>
          {(group) => (
            <li class="spacelist__group">
              <Dynamic
                component={compact() ? "h2" : "h3"}
                class="spacelist__group-title"
                id={`${groupId}-${group.kind}`}
              >
                {t(group.title)}
              </Dynamic>
              <ul class="spacelist__rows" aria-labelledby={`${groupId}-${group.kind}`}>
                <For each={group.entries}>{row}</For>
              </ul>
            </li>
          )}
        </For>
      </Show>
    </ul>
  );
}
