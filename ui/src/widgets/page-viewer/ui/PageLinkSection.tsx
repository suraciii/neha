// The public read-only link of one Page, inside the owner's Share & export
// popover: the address and its QR code once the link is on, the way to turn
// it on when it is not, and a two-step way to turn it off. A Space that does
// not serve public Pages, and a one-person Local Deployment, never show it.
// The client never builds the address: the Space names it when it answers.

import qrcode from "qrcode-generator";
import { createMemo, createSignal, createUniqueId, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import CopyButton from "@/shared/ui/CopyButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import type { PagePublicLink } from "./publicLink";

// The code's own module grid, drawn as the account QR codes are: a light
// ground with the quiet zone a scanner expects, so the modules stay crisp.
function PublicLinkQr(props: { value: string; label: string }) {
  const code = createMemo(() => {
    const qr = qrcode(0, "M");
    qr.addData(props.value);
    qr.make();
    const count = qr.getModuleCount();
    const quiet = 4;
    const modules: string[] = [];
    for (let row = 0; row < count; row += 1) {
      for (let col = 0; col < count; col += 1) {
        if (qr.isDark(row, col)) modules.push(`M${col + quiet} ${row + quiet}h1v1h-1z`);
      }
    }
    return { size: count + quiet * 2, path: modules.join("") };
  });

  return (
    <svg
      class="page-link__qr"
      role="img"
      aria-label={props.label}
      viewBox={`0 0 ${code().size} ${code().size}`}
      shape-rendering="crispEdges"
    >
      <rect class="page-link__qr-ground" width={code().size} height={code().size} />
      <path class="page-link__qr-modules" d={code().path} />
    </svg>
  );
}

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
            <PublicLinkQr value={link().url} label={t("page.link.qr")} />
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
