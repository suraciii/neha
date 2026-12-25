// One credential's own page: what it holds, who may use it, and the actions
// that change it. A sealed value never appears here; replacing it is its own
// page, and removing it asks first on this one.
import { createSignal, For, Show } from "solid-js";
import type { VaultEntry } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  isCardExpired,
  vaultBotsLabel,
  vaultShownValues,
  vaultTemplateLabel,
} from "@/shared/lib/vault";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import PageHeader from "@/shared/ui/PageHeader";
import { vaultLastUsedLabel } from "../model/display";
import {
  effectiveTemplate,
  entrySchemaSide,
  isConsumerTemplate,
  structuredEntry,
} from "../model/templates";
import { templateIcon } from "./VaultAddMenu";

export default function VaultDetail(props: {
  entry: VaultEntry;
  botNames: ReadonlyMap<string, string>;
  busy: boolean;
  // The Space's words after a refused action, kept on the page that asked.
  error: string | null;
  // Shown after a payment card's expiry was edited to remind the User about CVV.
  expiryUpdatedNote?: boolean;
  // A shell head names the page when it embeds the Vault; standalone pages draw their own.
  showHead: boolean;
  onBack: () => void;
  onEdit: () => void;
  onReplace: () => void;
  onRemove: () => Promise<void>;
}) {
  const [armed, setArmed] = createSignal(false);
  const template = () => effectiveTemplate(props.entry);
  const isCard = () => template() === "card";
  const consumer = () => isConsumerTemplate(template());
  const expired = () => isCard() && isCardExpired(props.entry.values);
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
  const granted = () => vaultBotsLabel(props.entry.bots, props.botNames, "detail");

  return (
    <>
      <Show when={props.showHead}>
        <PageHeader
          variant="subpage"
          backLabel={t("settings.back")}
          backDisabled={props.busy}
          title={typeName()}
          onBack={props.onBack}
        />
      </Show>
      <div class="vault-page__body vault-detail">
        <div class="vault-detail__intro">
          <span class="vault-detail__mark" aria-hidden="true">
            <Icon name={template() ? templateIcon[template()!] : "lock"} />
          </span>
          <h3 class="vault-detail__name">{props.entry.label || props.entry.name}</h3>
        </div>

        <Show when={broken()}>
          <Banner tone="error" role="alert" class="vault-detail__alert">
            <span>{t("vault.row.needsAttention.title")}</span>
            <span class="vault-detail__alert-text">{t("vault.row.needsAttention.text")}</span>
          </Banner>
        </Show>

        <dl class="vault-detail__group">
          <For each={fields()}>
            {(field) => (
              <div class="vault-detail__row">
                <dt>{field.title}</dt>
                <dd class="vault-detail__value">
                  <span>{field.text}</span>
                  <Show when={field.key === "expiry" && expired()}>
                    <Badge tone="danger">{t("vault.card.expired")}</Badge>
                  </Show>
                </dd>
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
          <Show when={!consumer()}>
            <div class="vault-detail__row">
              <dt>{t("vault.field.name")}</dt>
              <dd>
                <code>{props.entry.name}</code>
              </dd>
            </div>
          </Show>
        </dl>

        <Show when={props.expiryUpdatedNote}>
          <p class="vault-card-note" role="status">
            <Icon name="info" size="sm" />
            <span>{t("vault.card.expirySavedNote")}</span>
          </p>
        </Show>

        <Show when={props.error}>
          {(message) => (
            <Banner tone="error" role="alert" class="vault-detail__error">
              {message()}
            </Banner>
          )}
        </Show>

        <div class="vault-detail__actions">
          <Button
            variant="quiet"
            class="vault-detail__action"
            icon="edit"
            iconEnd="chevron-right"
            onClick={props.onEdit}
          >
            {t("vault.action.edit")}
          </Button>
          <Show when={holdsSecret()}>
            <Button
              variant="quiet"
              class="vault-detail__action"
              icon={isCard() ? "credit-card" : "key"}
              iconEnd="chevron-right"
              onClick={props.onReplace}
            >
              {broken()
                ? t("vault.replace.title")
                : isCard()
                  ? t("vault.card.replaceAction")
                  : t("vault.action.replace")}
            </Button>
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
