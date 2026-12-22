import { createSignal, Show } from "solid-js";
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
  templateLinkIsActive,
} from "../../model/botTemplate";
import BotTemplateLink from "../BotTemplateLink";
import "./BotTemplateCard.css";

// Draft: the newest draft in the Chat, downloadable or published after review.
// Replaced: an older draft a newer one superseded, shown quiet with only View
// details. Import: the confirmation card the Primary Bot offers for an uploaded
// file. Published: the live link matches this draft's snapshot. Revoked: the
// Bot's link was revoked and stays quiet until the owner publishes again.
export type { BotTemplateCardAction, BotTemplateCardStatus };

export interface BotTemplateCardProps {
  card: Card;
  status: BotTemplateCardStatus;
  // A draft's main action; absent keeps the PR1 offline download.
  action?: BotTemplateCardAction;
  // The Bot's link when the Card shows a published snapshot.
  templateLink?: BotTemplateStatusResult | null;
  onViewDetails?: (reference: BotTemplateCardReference) => void;
  onDownload?: (reference: BotTemplateCardReference) => Promise<string | null>;
  onImport?: (reference: BotTemplateCardReference) => void;
}

// One Bot template Card: the Bot's identity, what the template carries, the
// content left out, script and personal-detail warnings, and up to two actions.
// The Card holds only a summary and file digest; the drawer reads the full
// template and owns the review and download or import.
export default function BotTemplateCard(props: BotTemplateCardProps) {
  const reference = () => botTemplateCardReference(props.card);
  const summary = () => reference()?.summary;
  const [downloading, setDownloading] = createSignal(false);
  const [downloadError, setDownloadError] = createSignal<string | null>(null);
  const action = (): BotTemplateCardAction => props.action ?? "download";
  const publishedLink = () => {
    if (props.status !== "published") return null;
    const link = props.templateLink;
    if (link == null || link.url == null || !templateLinkIsActive(link)) return null;
    return link;
  };

  function summaryLine(): string[] {
    const value = summary();
    if (!value) return [];
    const parts = [t("bot.template.card.instructions")];
    if (value.guidelines > 0) {
      parts.push(
        value.guidelines === 1
          ? t("bot.template.card.guidelines.one")
          : t("bot.template.card.guidelines.many", { count: value.guidelines }),
      );
    }
    if (value.skills > 0) {
      parts.push(
        value.skills === 1
          ? t("bot.template.card.skills.one")
          : t("bot.template.card.skills.many", { count: value.skills }),
      );
    }
    if (value.starter_prompts > 0) {
      parts.push(
        value.starter_prompts === 1
          ? t("bot.template.card.starters.one")
          : t("bot.template.card.starters.many", { count: value.starter_prompts }),
      );
    }
    return parts;
  }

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
    if (props.status === "draft") return t("bot.template.card.draft");
    if (props.status === "replaced") return t("bot.template.card.replaced");
    if (props.status === "published") return t("bot.template.card.published");
    if (props.status === "revoked") return t("bot.template.card.revoked");
    return t("bot.template.card.template");
  }

  function download(): void {
    const current = reference();
    if (!current || downloading() || !props.onDownload) return;
    setDownloading(true);
    setDownloadError(null);
    void props
      .onDownload(current)
      .then((said) => {
        setDownloading(false);
        if (said !== null) setDownloadError(said);
      })
      .catch(() => {
        setDownloading(false);
        setDownloadError(t("error.generic"));
      });
  }

  // A draft whose scan reported soft warnings is downloaded only after the
  // review drawer confirms them for the current contents; the primary press
  // opens that drawer instead of exporting the card's digest directly.
  function onPrimaryAction(): void {
    const current = reference();
    if (!current) return;
    // Publishing or updating a link always opens the review drawer, where the
    // edited template, the scan, and any soft-warning confirmation live.
    if (props.status === "draft" && action() !== "download") {
      props.onViewDetails?.(current);
      return;
    }
    if (current.summary.soft_warnings > 0) {
      props.onViewDetails?.(current);
      return;
    }
    download();
  }

  return (
    <Show when={reference()} fallback={<CardPlaceholder kind={props.card.kind} />}>
      {(parsed) => (
        <article
          class={`bot-template-card bot-template-card--${props.status}`}
          data-bot-template-card={props.status}
          data-template-action={props.status === "draft" ? action() : undefined}
          data-template-mode={parsed().mode}
          aria-label={t("bot.template.card.aria", { name: parsed().summary.name })}
        >
          <header class="bot-template-card__head">
            <BotAvatar name={parsed().summary.name} picture={parsed().summary.picture} size="lg" />
            <div class="bot-template-card__identity">
              <div class="bot-template-card__title-row">
                <h3 class="bot-template-card__name">{parsed().summary.name}</h3>
                <Badge
                  tone={
                    props.status === "replaced" || props.status === "revoked" ? "subtle" : "accent"
                  }
                >
                  {statusLabel()}
                </Badge>
              </div>
              <Show when={parsed().summary.description.trim() !== ""}>
                <p class="bot-template-card__description">{parsed().summary.description}</p>
              </Show>
            </div>
          </header>

          <p class="bot-template-card__summary">{summaryLine().join(" · ")}</p>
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
          <Show
            when={
              parsed().summary.soft_warnings > 0 &&
              props.status !== "published" &&
              props.status !== "revoked"
            }
          >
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

          <Show when={publishedLink()}>
            {(link) => (
              <section class="bot-template-card__link" data-template-link="active">
                <BotTemplateLink url={link().url ?? ""} publishedAt={link().published_at} />
              </section>
            )}
          </Show>

          <div class="bot-template-card__actions">
            <Button variant="quiet" size="sm" onClick={() => props.onViewDetails?.(parsed())}>
              {t("bot.template.card.viewDetails")}
            </Button>
            <Show when={props.status === "draft" && action() === "download"}>
              <Button
                variant="primary"
                size="sm"
                icon="download"
                loading={downloading()}
                disabled={downloading()}
                onClick={onPrimaryAction}
              >
                {t("bot.template.card.download")}
              </Button>
            </Show>
            <Show when={props.status === "draft" && action() !== "download"}>
              <Button
                variant="primary"
                size="sm"
                icon={action() === "update" ? "link" : "share"}
                onClick={onPrimaryAction}
              >
                {action() === "update"
                  ? t("bot.template.card.updateLink")
                  : t("bot.template.card.publish")}
              </Button>
            </Show>
            <Show when={props.status === "import"}>
              <Button variant="primary" size="sm" onClick={() => props.onImport?.(parsed())}>
                {t("bot.template.card.import")}
              </Button>
            </Show>
          </div>
          <Show when={downloadError()}>
            {(said) => (
              <p class="bot-template-card__error" role="alert">
                {said()}
              </p>
            )}
          </Show>
        </article>
      )}
    </Show>
  );
}
