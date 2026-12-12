// One credential's own page: what it holds, who may use it, and the actions
// that change it. A sealed value never appears here; replacing it is its own
// page, and removing it asks first on this one.
import { createSignal, For, Show } from "solid-js";
import type { Bot, VaultEntry } from "@/shared/api";
import { t } from "@/shared/i18n";
import { vaultShownValues, vaultTemplateLabel } from "@/shared/lib/vault";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { chosenBotIds, vaultLastUsedLabel } from "../model/display";
import { effectiveTemplate, entrySchemaSide, structuredEntry } from "../model/templates";
import { templateIcon } from "./VaultAddMenu";
import VaultPageHead from "./VaultPageHead";

export default function VaultDetail(props: {
  entry: VaultEntry;
  bots: Bot[];
  busy: boolean;
  // The Space's words after a refused action, kept on the page that asked.
  error: string | null;
  onBack: () => void;
  onEdit: () => void;
  onReplace: () => void;
  onRemove: () => Promise<void>;
}) {
  const [armed, setArmed] = createSignal(false);
  const template = () => effectiveTemplate(props.entry);
  const typeName = () => vaultTemplateLabel(template()) ?? t("vault.template.custom");
  const broken = () => props.entry.readable === false;
  // An entry with no write-only field has nothing to replace or repair. A
  // record written before schemas holds one sealed value with no fields, and it
  // is replaced through the same page.
  const holdsSecret = () => {
    if (!structuredEntry(props.entry)) return true;
    const side = entrySchemaSide(props.entry, true);
    return side !== null && side.fields.length > 0;
  };
  const fields = () => vaultShownValues(props.entry);
  const lastUsed = () => vaultLastUsedLabel(props.entry.last_used);
  // The granted Bots by the names that still exist, in the entry's own order.
  const grantedNames = () =>
    chosenBotIds(props.entry.bots).flatMap((id) => {
      const bot = props.bots.find((candidate) => candidate.id === id);
      return bot ? [bot.name] : [];
    });
  const granted = () => {
    if (props.entry.bots === "all") return t("vault.row.bots.all");
    const names = grantedNames();
    return names.length > 0 ? names.join(", ") : t("vault.row.bots.none");
  };

  return (
    <>
      <VaultPageHead title={typeName()} onBack={props.onBack} />
      <div class="vault-page__body vault-detail">
        <div class="vault-detail__intro">
          <span class="vault-detail__mark" aria-hidden="true">
            <Icon name={template() ? templateIcon[template()!] : "lock"} />
          </span>
          <h3 class="vault-detail__name">{props.entry.label || props.entry.name}</h3>
        </div>

        <Show when={broken()}>
          <div class="vault-detail__alert" role="alert">
            <Icon name="alert" size="sm" />
            <div>
              <p>{t("vault.row.needsAttention.title")}</p>
              <p class="vault-detail__alert-text">{t("vault.row.needsAttention.text")}</p>
            </div>
          </div>
        </Show>

        <dl class="vault-detail__group">
          <For each={fields()}>
            {(field) => (
              <div class="vault-detail__row">
                <dt>{field.title}</dt>
                <dd>{field.text}</dd>
              </div>
            )}
          </For>
          <Show when={props.entry.hint}>
            {(hint) => (
              <div class="vault-detail__row">
                <dt>{t("vault.field.hint")}</dt>
                <dd>{hint()}</dd>
              </div>
            )}
          </Show>
          <div class="vault-detail__row">
            <dt>{t("vault.field.bots")}</dt>
            <dd>{granted()}</dd>
          </div>
          <Show when={lastUsed()}>
            {(used) => (
              <div class="vault-detail__row">
                <dt>{t("vault.field.lastUsed")}</dt>
                <dd>{used()}</dd>
              </div>
            )}
          </Show>
          <div class="vault-detail__row">
            <dt>{t("vault.field.name")}</dt>
            <dd>
              <code>{props.entry.name}</code>
            </dd>
          </div>
        </dl>

        <Show when={props.error}>
          {(message) => (
            <p class="vault-detail__error" role="alert">
              {message()}
            </p>
          )}
        </Show>

        <div class="vault-detail__actions">
          <button type="button" class="vault-detail__action" onClick={props.onEdit}>
            <Icon name="edit" size="sm" />
            <span>{t("vault.action.edit")}</span>
            <Icon name="chevron-right" size="sm" />
          </button>
          <Show when={holdsSecret()}>
            <button type="button" class="vault-detail__action" onClick={props.onReplace}>
              <Icon name="key" size="sm" />
              <span>{broken() ? t("vault.replace.title") : t("vault.action.replace")}</span>
              <Icon name="chevron-right" size="sm" />
            </button>
          </Show>
          <InlineConfirm
            armed={armed()}
            label={t("common.remove")}
            actionClass="vault-detail__action vault-detail__action--danger"
            confirmLabel={t("vault.remove.confirm")}
            hint={t("vault.remove.hint", { name: props.entry.name })}
            disabled={props.busy}
            onArm={() => setArmed(true)}
            onCancel={() => setArmed(false)}
            onConfirm={props.onRemove}
          />
        </div>
      </div>
    </>
  );
}
