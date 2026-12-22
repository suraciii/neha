// One Bot template's public link: its address, a copy control, the QR code a
// phone scans, and when the link first published. Shared by the Chat card, the
// review drawer, and the Bot settings panel so the link reads the same in all
// three places. The client never builds the address: the Space names it in the
// owner's status answer.
import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import { dateTimeLabel } from "@/shared/lib/format";
import CopyButton from "@/shared/ui/CopyButton";
import LinkQr from "@/shared/ui/LinkQr";
import "./BotTemplateLink.css";

export interface BotTemplateLinkProps {
  url: string;
  publishedAt?: string | null;
  // Whether to show the QR code beside the address. Defaults to true; compact
  // draft-update reviews can omit it until the link is published.
  showQr?: boolean;
  class?: string;
}

export default function BotTemplateLink(props: BotTemplateLinkProps) {
  let address: HTMLElement | undefined;
  return (
    <div class={["bot-template-link", props.class ?? ""].filter(Boolean).join(" ")}>
      <div class="bot-template-link__url">
        {/* biome-ignore lint/a11y/noNoninteractiveTabindex: focusable public link receives focus on clipboard copy fallback. */}
        <code class="bot-template-link__address" ref={address} tabindex="0">
          {props.url}
        </code>
        <CopyButton
          value={props.url}
          label={t("bot.template.link.copy")}
          copiedLabel={t("bot.template.link.copied")}
          failedLabel={t("bot.template.link.copyFailed")}
          fallbackElement={() => address}
        />
      </div>
      <Show when={props.showQr !== false}>
        <LinkQr value={props.url} label={t("bot.template.link.qr")} class="bot-template-link__qr" />
      </Show>
      <Show when={props.publishedAt}>
        {(at) => (
          <p class="bot-template-link__meta">
            {t("bot.template.link.publishedAt", { time: dateTimeLabel(at()) })}
          </p>
        )}
      </Show>
    </div>
  );
}
