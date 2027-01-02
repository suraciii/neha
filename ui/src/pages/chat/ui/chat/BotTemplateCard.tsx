import { Show } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type { BotTemplateStatusResult, Card } from "@/shared/api";
import { t } from "@/shared/i18n";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import { CardPlaceholder } from "@/shared/ui/CardPlaceholder";
import Icon from "@/shared/ui/Icon";
import {
  type BotTemplateCardAction,
  type BotTemplateCardReference,
  type BotTemplateCardStatus,
  botTemplateCardReference,
  templateContents,
  templateLinkIsActive,
} from "../../model/botTemplate";
import BotTemplateLink from "../BotTemplateLink";
import "./BotTemplateCard.css";

// Draft: the newest draft in the Chat, reviewed before saving or publishing.
// Replaced: an older draft a newer one superseded, shown quiet with only View
// details. Import: the confirmation card the Primary Bot offers for an
// uploaded file. Published: the live link matches this draft's snapshot.
// Revoked: the Bot's link was revoked and stays quiet until the owner
// publishes again.
export type { BotTemplateCardAction, BotTemplateCardStatus };

export interface BotTemplateCardProps {
  card: Card;
  status: BotTemplateCardStatus;
  // A hosted draft with an active link for another snapshot updates the link
  // from its review; every other draft keeps the upstream review action.
  action?: BotTemplateCardAction;
  // The Bot's link status; a published Card reads its address, QR, and time.
  templateLink?: BotTemplateStatusResult | null;
  onViewDetails?: (reference: BotTemplateCardReference) => void;
}

// One Bot template Card: the Bot's identity, what the template carries, the
// content left out, script and personal-detail warnings, and its review or
// import action. The Card holds only a summary and file digest; the drawer
// reads the full template and owns the review, save, or import.
export default function BotTemplateCard(props: BotTemplateCardProps) {
  const reference = () => botTemplateCardReference(props.card);
  const action = (): BotTemplateCardAction => props.action ?? "download";
  const terminal = () => props.status === "replaced" || props.status === "revoked";
  const publishedLink = () => {
    if (props.status !== "published") return null;
    const link = props.templateLink;
    if (link == null || link.url == null || !templateLinkIsActive(link)) return null;
    return link;
  };

  function excludedLine(): string {
    const value = reference();
    if (!value) return "";
    if (value.excluded_plugins > 0) {
      return value.excluded_plugins === 1
        ? t("bot.template.card.excludedPlugins.one")
        : t("bot.template.card.excludedPlugins.many", { count: value.excluded_plugins });
    }
    return t("bot.template.card.excluded");
  }

  function statusLabel(): string {
    if (props.status === "replaced") return t("bot.template.card.replaced");
    if (props.status === "published") return t("bot.template.card.published");
    if (props.status === "revoked") return t("bot.template.card.revoked");
    return t("bot.template.card.template");
  }

  // A draft always opens its compact review: the reader sees and confirms the
  // exact contents there before anything is exported or saved. A draft with
  // soft warnings names the review action first.
  function reviewLabel(value: BotTemplateCardReference): string {
    return value.summary.soft_warnings > 0
      ? t("bot.template.card.review")
      : t("bot.template.card.share");
  }

  return (
    <Show when={reference()} fallback={<CardPlaceholder kind={props.card.kind} />}>
      {(parsed) => (
        <article
          class={`bot-template-card bot-template-card--${props.status}`}
          data-bot-template-card={props.status}
          data-template-mode={parsed().mode}
          data-template-action={props.status === "draft" ? action() : undefined}
          aria-label={t("bot.template.card.aria", { name: parsed().summary.name })}
        >
          <Show
            when={terminal()}
            fallback={
              <>
                <header class="bot-template-card__head">
                  <BotAvatar
                    name={parsed().summary.name}
                    picture={parsed().summary.picture}
                    size="lg"
                  />
                  <div class="bot-template-card__identity">
                    <div class="bot-template-card__title-row">
                      <h3 class="bot-template-card__name">{parsed().summary.name}</h3>
                      <Show when={props.status !== "draft"}>
                        <Badge tone="accent">{statusLabel()}</Badge>
                      </Show>
                    </div>
                    <Show when={parsed().summary.description.trim() !== ""}>
                      <p class="bot-template-card__description">{parsed().summary.description}</p>
                    </Show>
                  </div>
                </header>

                <Show when={publishedLink()}>
                  {(link) => (
                    <section class="bot-template-card__link" data-template-link="active">
                      <BotTemplateLink url={link().url ?? ""} publishedAt={link().published_at} />
                    </section>
                  )}
                </Show>

                <p class="bot-template-card__summary">{templateContents(parsed().summary, true)}</p>
                <p class="bot-template-card__excluded">{excludedLine()}</p>

                <Show when={parsed().summary.skill_scripts > 0}>
                  <p class="bot-template-card__warning" role="note" data-template-script-warning>
                    <Icon name="alert" size="sm" />
                    <span>
                      {parsed().summary.skill_scripts === 1
                        ? t("bot.template.card.scriptWarning.one")
                        : t("bot.template.card.scriptWarning.many", {
                            count: parsed().summary.skill_scripts,
                          })}
                    </span>
                  </p>
                </Show>
                <Show when={parsed().summary.soft_warnings > 0}>
                  <p class="bot-template-card__warning" role="note" data-template-soft-warning>
                    <Icon name="alert" size="sm" />
                    <span>
                      {parsed().summary.soft_warnings === 1
                        ? t("bot.template.card.softWarning.one")
                        : t("bot.template.card.softWarning.many", {
                            count: parsed().summary.soft_warnings,
                          })}
                    </span>
                  </p>
                </Show>

                <div class="bot-template-card__actions">
                  <Show
                    when={props.status === "published"}
                    fallback={
                      <Button
                        variant="primary"
                        size="sm"
                        class="bot-template-card__review"
                        icon={
                          props.status === "draft" && action() === "update" ? "link" : undefined
                        }
                        onClick={() => props.onViewDetails?.(parsed())}
                      >
                        {props.status === "import"
                          ? t("bot.template.card.import")
                          : action() === "update"
                            ? t("bot.template.card.updateLink")
                            : reviewLabel(parsed())}
                      </Button>
                    }
                  >
                    <Button
                      variant="quiet"
                      size="sm"
                      onClick={() => props.onViewDetails?.(parsed())}
                    >
                      {t("bot.template.card.viewDetails")}
                    </Button>
                  </Show>
                </div>
              </>
            }
          >
            <div class="bot-template-card__terminal">
              <Badge tone="subtle">{statusLabel()}</Badge>
              <h3 class="bot-template-card__terminal-name">{parsed().summary.name}</h3>
              <Button variant="quiet" size="sm" onClick={() => props.onViewDetails?.(parsed())}>
                {t("bot.template.card.viewDetails")}
              </Button>
            </div>
          </Show>
        </article>
      )}
    </Show>
  );
}
