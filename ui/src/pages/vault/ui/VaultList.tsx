// The Vault listing: one group row, the entries the User holds, and the search
// that narrows them. A row names what the entry is for; its granted Bots and
// every action live on the entry's own page.
import type { JSX } from "@solidjs/web";
import { createEffect, For, Show } from "solid-js";
import type { Bot, VaultEntry, VaultTemplate } from "@/shared/api";
import type { MessageKey } from "@/shared/i18n";
import { t } from "@/shared/i18n";
import { openShortcutLayer } from "@/shared/lib/interaction";
import {
  cardSummary,
  isCardExpired,
  vaultBotsLabel,
  vaultShownValues,
  vaultTemplateLabel,
} from "@/shared/lib/vault";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import { Select } from "@/shared/ui/Field";
import FilterChip from "@/shared/ui/FilterChip";
import Icon, { type IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import SearchInput from "@/shared/ui/SearchInput";
import { LoadingState } from "@/shared/ui/Spinner";
import { vaultCreateTitle } from "../model/display";
import { effectiveTemplate, VAULT_CATEGORIES, type VaultCategory } from "../model/templates";
import type { createVaultWorkspace } from "../model/workspace";

import { templateIcon } from "./VaultAddMenu";

const CATEGORY_LABEL: Record<VaultCategory, MessageKey> = {
  all: "vault.category.all",
  login: "vault.category.login",
  card: "vault.category.card",
  contact: "vault.category.contact",
  secrets: "vault.category.secrets",
};

// What a row says under its name: the value the User knows the entry by, or
// the type when the entry keeps every field sealed.
function entrySummary(entry: VaultEntry): string {
  const template = effectiveTemplate(entry);
  if (template === "secret") return vaultTemplateLabel("secret") ?? "";
  if (template === "card") return cardSummary(entry);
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
  tools?: JSX.Element;
  inlineSearch?: boolean;
  addLabel: string;
  onCreate: (template: VaultTemplate) => void;
  onCloseSearch: () => void;
  onOpen: (entry: VaultEntry) => void;
}) {
  const w = props.workspace;
  const ready = () => w.status() === "ready";
  const emptyTemplate = () => {
    const group = w.category();
    return group === "all" || group === "secrets" ? null : group;
  };
  const unavailableScope = () => {
    const id = w.botScope();
    return id && id !== "none" && !props.botNames.has(id) ? id : null;
  };
  const showInlineBotScope = () =>
    props.inlineSearch === true &&
    (props.bots.length > 1 || w.botScope() !== null) &&
    (ready() || w.entries().length > 0);

  createEffect(w.searchOpen, (open) => {
    if (open) return openShortcutLayer({ id: "vault-search", close: props.onCloseSearch });
  });

  return (
    <div class="vault-list-pane">
      <div class="vault-toolbar">
        {/* A failed first read is not a Vault with zero credentials. */}
        <Show when={ready() || w.entries().length > 0}>
          <fieldset class="vault-groups" aria-label={t("vault.filter.template")}>
            <For each={VAULT_CATEGORIES}>
              {(group) => (
                <FilterChip
                  class="vault-group"
                  data-group={group}
                  active={w.category() === group}
                  count={w.counts()[group]}
                  onClick={() => w.setCategory(group)}
                >
                  {t(CATEGORY_LABEL[group])}
                </FilterChip>
              )}
            </For>
          </fieldset>
        </Show>
        {props.tools}
        <Show when={showInlineBotScope()}>
          <Select
            class="vault-toolbar__scope"
            size="sm"
            ariaLabel={t("vault.filter.bot")}
            value={w.botScope() ?? "all"}
            onChange={(event) =>
              w.setBotScope(event.currentTarget.value === "all" ? null : event.currentTarget.value)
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
      </div>

      <Show when={w.searchOpen() && !props.inlineSearch}>
        <div class="vault-search">
          <SearchInput
            class="vault-search__input"
            ariaLabel={t("vault.search")}
            placeholder={t("vault.search")}
            value={w.query()}
            onInput={(value) => w.setQuery(value)}
            ref={(element) => {
              // Returning to filtered results shouldn't summon the phone keyboard.
              if (!w.hasSearch()) queueMicrotask(() => element.focus());
            }}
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
          <IconButton icon="x" size="md" label={t("search.close")} onClick={props.onCloseSearch} />
        </div>
      </Show>

      <Show when={w.visible().length > 0}>
        <ul class="vault-rows" aria-label={t("vault.title")}>
          <For each={w.visible()} keyed={(entry) => entry.entry}>
            {(entry) => (
              <li class="vault-entry" data-vault-entry={entry().entry}>
                <Button
                  variant="ghost"
                  class="vault-entry__button"
                  onClick={() => props.onOpen(entry())}
                >
                  <span class="vault-entry__mark" aria-hidden="true">
                    <Icon name={rowMark(entry())} size="sm" />
                  </span>
                  <span class="vault-entry__copy">
                    <span class="vault-entry__title-row">
                      <span class="vault-entry__label">{entry().label || entry().name}</span>
                      <Show
                        when={
                          effectiveTemplate(entry()) === "card" && isCardExpired(entry().values)
                        }
                      >
                        <Badge tone="danger" class="vault-entry__expired">
                          {t("vault.card.expired")}
                        </Badge>
                      </Show>
                    </span>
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
                </Button>
              </li>
            )}
          </For>
        </ul>
      </Show>

      <Show when={ready() && w.visible().length === 0}>
        <Show
          when={w.hasSearch()}
          fallback={
            <EmptyState
              class="vault-empty"
              live
              title={w.category() === "all" ? t("vault.empty.list") : t("vault.empty.group")}
              description={
                emptyTemplate()
                  ? undefined
                  : t(w.category() === "secrets" ? "vault.empty.secrets" : "vault.empty.text", {
                      add: props.addLabel,
                    })
              }
              action={
                <Show when={emptyTemplate()} keyed>
                  {(template) => (
                    <Button variant="quiet" onClick={() => props.onCreate(template)}>
                      {vaultCreateTitle(template)}
                    </Button>
                  )}
                </Show>
              }
            />
          }
        >
          <EmptyState
            class="vault-empty"
            live
            title={t("vault.noMatch.title")}
            description={t("vault.noMatch.text")}
            action={
              <Button
                variant="quiet"
                onClick={() => {
                  w.setCategory("all");
                  props.onCloseSearch();
                }}
              >
                {t("vault.filter.clear")}
              </Button>
            }
          />
        </Show>
      </Show>
      <Show when={(w.status() === "idle" || w.status() === "loading") && w.entries().length === 0}>
        <LoadingState class="vault-empty__line" label={t("vault.loading")} />
      </Show>
    </div>
  );
}
