// The public read-only link of one Page, inside the owner's Share & export
// popover: the address and its QR code once the link is on, the way to turn
// it on when it is not, and a two-step way to turn it off. A Space that does
// not serve public Pages, and a one-person Local Deployment, never show it.
// The client never builds the address: the Space names it when it answers.

import { createSignal, createUniqueId, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import CopyButton from "@/shared/ui/CopyButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import LinkQr from "@/shared/ui/LinkQr";
import type { PagePublicLink } from "./publicLink";

export interface PageLinkSectionProps {
  link: PagePublicLink | null;
  // A write to the link is on its way to the Space.
  busy: boolean;
  // The last write's failure, in the reader's words.
  error: string | null;
  onEnable: () => void;
  onRevoke: () => Promise<void>;
}

export default function PageLinkSection(props: PageLinkSectionProps) {
  const [armed, setArmed] = createSignal(false);
  const sectionTitle = createUniqueId();
  let address: HTMLElement | undefined;

  async function revoke() {
    await props.onRevoke();
    setArmed(false);
  }

  return (
    <section class="page-link" aria-labelledby={sectionTitle}>
      <h3 class="page-export__label" id={sectionTitle}>
        {t("page.link.title")}
      </h3>
      <p class="page-export__hint">{t("page.link.hint")}</p>
      <Show
        when={props.link}
        fallback={
          <Button
            variant="quiet"
            size="sm"
            icon="link"
            class="page-export__action"
            loading={props.busy}
            onClick={props.onEnable}
          >
            {t("page.link.enable")}
          </Button>
        }
      >
        {(link) => (
          <>
            <div class="page-link__url">
              {/* biome-ignore lint/a11y/noNoninteractiveTabindex: focusable public link receives focus on clipboard copy fallback and when revoke confirmation closes. */}
              <code class="page-link__address" ref={address} tabindex="0">
                {link().url}
              </code>
              <CopyButton
                value={link().url}
                label={t("page.link.copy")}
                copiedLabel={t("page.link.copied")}
                failedLabel={t("page.link.copyFailed")}
                fallbackElement={() => address}
              />
            </div>
            <LinkQr value={link().url} label={t("page.link.qr")} class="page-link__qr" />
            <InlineConfirm
              class="page-link__revoke"
              armed={armed()}
              label={t("page.link.revoke")}
              confirmLabel={t("page.link.revoke.action")}
              hint={t("page.link.revoke.hint")}
              actionVariant="quiet"
              actionSize="sm"
              actionClass="page-export__action"
              disabled={props.busy}
              onArm={() => setArmed(true)}
              onCancel={() => setArmed(false)}
              onConfirm={revoke}
              fallback={() => address}
            />
          </>
        )}
      </Show>
      <Show when={props.error}>
        <Banner tone="error" class="page-link__error">
          {props.error}
        </Banner>
      </Show>
    </section>
  );
}
