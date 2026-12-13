// The Vault listing: one group row, the entries the User holds, and the search
// that narrows them. A row names what the entry is for; its granted Bots and
// every action live on the entry's own page.
import { For, Show } from "solid-js";
import type { Bot, VaultEntry } from "@/shared/api";
import type { MessageKey } from "@/shared/i18n";
import { t } from "@/shared/i18n";
import { vaultBotsLabel, vaultShownValues, vaultTemplateLabel } from "@/shared/lib/vault";
import EmptyState from "@/shared/ui/EmptyState";
import { Input, Select } from "@/shared/ui/Field";
import Icon, { type IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import { effectiveTemplate, type VaultCategory } from "../model/templates";
import type { createVaultWorkspace } from "../model/workspace";

import { templateIcon } from "./VaultAddMenu";

const CATEGORY_LABEL: Record<VaultCategory, MessageKey> = {
  all: "vault.category.all",
  login: "vault.category.login",
  contact: "vault.category.contact",
  other: "vault.category.other",
};

// What a row says under its name: the value the User knows the entry by, or
// the type when the entry keeps every field sealed.
function entrySummary(entry: VaultEntry): string {
  const template = effectiveTemplate(entry);
  if (template === "secret") return vaultTemplateLabel("secret") ?? "";
  const values = entry.values ?? {};
  const text = (key: string): string => {
    const value = values[key];
    return value === undefined || value === null ? "" : String(value);
  };
  // A row names what the User recognizes the entry by: the account for a
  // login, the person for contact details, the host for a machine.
  if (template === "login") return text("username") || text("url");
  const shown = vaultShownValues(entry)
    .map((value) => value.text)
    .filter((value) => value !== "")
    .join(" · ");
  if (shown !== "") return shown;
  // A custom entry with every field sealed still names its type.
  return template === null
    ? (vaultTemplateLabel("custom") ?? "")
    : (vaultTemplateLabel(template) ?? "");
}

function rowMark(entry: VaultEntry): IconName {
  const template = effectiveTemplate(entry);
  return template === null ? "lock" : templateIcon[template];
}

export default function VaultList(props: {
  workspace: ReturnType<typeof createVaultWorkspace>;
  bots: Bot[];
  botNames: ReadonlyMap<string, string>;
  searchOpen: boolean;
  onCloseSearch: () => void;
  onOpen: (entry: VaultEntry) => void;
}) {
  const w = props.workspace;
  const searching = () => props.searchOpen || w.query().trim() !== "";
  const unavailableScope = () => {
    const id = w.botScope();
    return id && id !== "none" && !props.botNames.has(id) ? id : null;
  };

  function groups(): VaultCategory[] {
    const list: VaultCategory[] = ["all", "login", "contact"];
    if (w.hasOther()) list.push("other");
    return list;
  }

  return (
    <div class="vault-list-pane">
      {/* Groups count personal credentials only. With none to count, a row of
          zeroes would describe filters rather than the Vault, so it stays out
          until there is something to narrow. */}
      <Show when={w.entries().length > 0}>
        <div class="vault-groups">
          <For each={groups()}>
            {(group) => (
              <button
                type="button"
                class="vault-group"
                data-group={group}
                aria-pressed={w.category() === group ? "true" : "false"}
                onClick={() => w.setCategory(group)}
              >
                {t(CATEGORY_LABEL[group])}
                <span class="vault-group__count">{w.counts()[group]}</span>
              </button>
            )}
          </For>
        </div>
      </Show>

      <Show when={searching()}>
        <div class="vault-search">
          <Icon name="search" size="sm" />
          <Input
            type="search"
            class="vault-search__input"
            ariaLabel={t("vault.search")}
            placeholder={t("vault.search")}
            autocomplete="off"
            value={w.query()}
            onInput={(event) => w.setQuery(event.currentTarget.value)}
            ref={(element) => queueMicrotask(() => element.focus())}
          />
          <Show when={props.bots.length > 0 || w.botScope() !== null}>
            <Select
              class="vault-search__scope"
              ariaLabel={t("vault.filter.bot")}
              value={w.botScope() ?? "all"}
              onChange={(event) =>
                w.setBotScope(
                  event.currentTarget.value === "all" ? null : event.currentTarget.value,
                )
              }
            >
              <option value="all">{t("vault.filter.bot.all")}</option>
              <option value="none">{t("vault.row.bots.none")}</option>
              <Show when={unavailableScope()}>
                {(id) => (
                  <option disabled value={id()}>
                    {t("vault.field.bots.unavailable")}
                  </option>
                )}
              </Show>
              <For each={props.bots}>
                {(bot) => <option value={bot.id}>{props.botNames.get(bot.id)}</option>}
              </For>
            </Select>
          </Show>
          <IconButton icon="x" label={t("common.close")} onClick={props.onCloseSearch} />
        </div>
      </Show>

      <Show when={w.visible().length > 0}>
        <ul class="vault-rows" aria-label={t("vault.title")}>
          <For each={w.visible()} keyed={(entry) => entry.entry}>
            {(entry) => (
              <li class="vault-entry" data-vault-entry={entry().entry}>
                <button
                  type="button"
                  class="vault-entry__button"
                  onClick={() => props.onOpen(entry())}
                >
                  <span class="vault-entry__mark" aria-hidden="true">
                    <Icon name={rowMark(entry())} size="sm" />
                  </span>
                  <span class="vault-entry__copy">
                    <span class="vault-entry__label">{entry().label || entry().name}</span>
                    <Show
                      when={entry().readable !== false}
                      fallback={
                        <span class="vault-entry__warn">
                          <Icon name="alert" size="sm" />
                          {t("vault.row.needsAttention.title")}
                        </span>
                      }
                    >
                      <span class="vault-entry__meta">{entrySummary(entry())}</span>
                    </Show>
                  </span>
                  <span class="vault-entry__scope">
                    {vaultBotsLabel(entry().bots, props.botNames)}
                  </span>
                  <Icon name="chevron-right" size="sm" />
                </button>
              </li>
            )}
          </For>
        </ul>
      </Show>

      <Show when={entriesReady() && w.visible().length === 0}>
        <Show
          when={w.entries().length > 0 && (w.query().trim() !== "" || w.botScope() !== null)}
          fallback={
            <EmptyState
              class="vault-empty"
              title={w.entries().length > 0 ? t("vault.empty.group") : t("vault.empty.list")}
            />
          }
        >
          <EmptyState
            class="vault-empty"
            live
            title={t("vault.noMatch.title")}
            description={t("vault.noMatch.text")}
            action={
              <button
                type="button"
                class="btn btn--quiet"
                onClick={() => {
                  w.clearNarrowing();
                  props.onCloseSearch();
                }}
              >
                {t("vault.filter.clear")}
              </button>
            }
          />
        </Show>
      </Show>
      <Show when={!entriesReady() && w.visible().length === 0}>
        <p class="vault-empty__line" role="status">
          {t("vault.loading")}
        </p>
      </Show>
    </div>
  );

  function entriesReady(): boolean {
    return w.status() === "ready";
  }
}
