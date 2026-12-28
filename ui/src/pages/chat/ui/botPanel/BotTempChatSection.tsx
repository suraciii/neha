import { createEffect, createSignal, onCleanup, Show, untrack } from "solid-js";
import type { Bot, BotTempChatStatusResult, Commands } from "@/shared/api";
import { t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { dateTimeLabel } from "@/shared/lib/format";
import Button from "@/shared/ui/Button";
import CopyButton from "@/shared/ui/CopyButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import LinkQr from "@/shared/ui/LinkQr";

export interface BotTempChatSectionProps {
  bot: Bot;
  commands: Commands;
  disabled: boolean;
  personalModelBlocked: boolean;
}

/**
 * Compact 24-hour temporary chat link controls at the bottom of the
 * "Use together" Share sheet pane. Lazy-loads the Bot's current link status
 * and offers one-click create, copy/QR, and inline-confirmed revoke.
 */
export default function BotTempChatSection(props: BotTempChatSectionProps) {
  const [status, setStatus] = createSignal<BotTempChatStatusResult | null>(null);
  const [loading, setLoading] = createSignal(false);
  const [creating, setCreating] = createSignal(false);
  const [revoking, setRevoking] = createSignal(false);
  const [revokeArmed, setRevokeArmed] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  let createBtnEl: HTMLButtonElement | undefined;
  let addressEl: HTMLElement | undefined;
  let requestSeq = 0;

  onCleanup(() => {
    requestSeq += 1;
  });

  async function loadStatus(botId: string) {
    const seq = ++requestSeq;
    setLoading(true);
    setError(null);
    setRevokeArmed(false);
    try {
      const answer = await props.commands.command("bot_temp_chat_status", { bot: botId });
      if (seq !== requestSeq || props.bot.id !== botId) return;
      setStatus(answer);
    } catch {
      if (seq !== requestSeq || props.bot.id !== botId) return;
      setStatus(null);
    } finally {
      if (seq === requestSeq) setLoading(false);
    }
  }

  let loadedBot: string | null = null;
  createEffect(
    () => props.bot.id,
    (botId) => {
      if (botId === loadedBot) return;
      loadedBot = botId;
      setStatus(null);
      setCreating(false);
      setRevoking(false);
      setRevokeArmed(false);
      setError(null);
      void untrack(() => loadStatus(botId));
    },
  );

  async function createLink() {
    if (creating() || revoking() || props.disabled || props.personalModelBlocked) return;
    const botId = props.bot.id;
    const seq = ++requestSeq;
    setCreating(true);
    setError(null);
    try {
      const answer = await props.commands.command("bot_temp_chat_create", { bot: botId });
      if (seq !== requestSeq || props.bot.id !== botId) return;
      setStatus(answer);
    } catch (reason) {
      if (seq !== requestSeq || props.bot.id !== botId) return;
      const detail = messageFor(reason);
      setError(detail || t("bot.share.tempLink.createFailed"));
    } finally {
      if (seq === requestSeq) setCreating(false);
    }
  }

  async function revokeLink() {
    if (revoking() || creating() || props.disabled) return;
    const botId = props.bot.id;
    const seq = ++requestSeq;
    setRevoking(true);
    setError(null);
    try {
      await props.commands.command("bot_temp_chat_revoke", { bot: botId });
      if (seq !== requestSeq || props.bot.id !== botId) return;
      setRevokeArmed(false);
      setStatus((prev) => ({
        bot: botId,
        active: false,
        used_messages: 0,
        max_messages: prev?.max_messages ?? 100,
      }));
      queueMicrotask(() => {
        if (createBtnEl?.isConnected) createBtnEl.focus({ preventScroll: true });
      });
    } catch (reason) {
      if (seq !== requestSeq || props.bot.id !== botId) return;
      const detail = messageFor(reason);
      setError(detail || t("bot.share.tempLink.revokeFailed"));
    } finally {
      if (seq === requestSeq) setRevoking(false);
    }
  }

  const activeLink = () => {
    if (props.personalModelBlocked) return null;
    const current = status();
    if (!current || !current.active || !current.url) return null;
    return current;
  };

  return (
    <div class="bot-share__temp-link" data-bot-share-temp-link>
      <p class="bot-share__temp-link-title">{t("bot.share.tempLink.title")}</p>
      <p class="bot-share__invite-note">{t("bot.share.tempLink.note")}</p>

      <Show
        when={activeLink()}
        fallback={
          <>
            <Show when={props.personalModelBlocked}>
              <p class="bot-share__invite-note" data-bot-share-temp-link-personal-note>
                {t("bot.share.tempLink.personalModelNote")}
              </p>
            </Show>
            <Button
              ref={(element) => {
                createBtnEl = element;
              }}
              variant="quiet"
              icon="link"
              loading={creating() || loading()}
              disabled={props.disabled || props.personalModelBlocked || creating() || loading()}
              data-bot-share-temp-link-create
              onClick={() => void createLink()}
            >
              {creating() ? t("bot.share.tempLink.creating") : t("bot.share.tempLink.create")}
            </Button>
          </>
        }
      >
        {(link) => (
          <div class="bot-share__temp-link-active" data-bot-share-temp-link-active>
            <div class="bot-share__temp-link-url">
              {/* biome-ignore lint/a11y/noNoninteractiveTabindex: focusable public link receives focus on clipboard copy fallback. */}
              <code class="bot-share__temp-link-address" ref={addressEl} tabindex="0">
                {link().url}
              </code>
              <CopyButton
                value={link().url ?? ""}
                label={t("bot.share.tempLink.copy")}
                copiedLabel={t("bot.share.tempLink.copied")}
                failedLabel={t("bot.share.tempLink.copyFailed")}
                fallbackElement={() => addressEl}
              />
            </div>
            <LinkQr
              value={link().url ?? ""}
              label={t("bot.share.tempLink.qr")}
              class="bot-share__temp-link-qr"
            />
            <Show when={link().expires_at}>
              {(expiresAt) => (
                <p class="bot-share__invite-note" data-bot-share-temp-link-meta>
                  {t("bot.share.tempLink.meta", {
                    time: dateTimeLabel(expiresAt()),
                    used: link().used_messages,
                    max: link().max_messages,
                  })}
                </p>
              )}
            </Show>
            <InlineConfirm
              class="bot-share__temp-link-revoke"
              armed={revokeArmed()}
              label={t("bot.share.tempLink.revoke")}
              confirmLabel={t("bot.share.tempLink.revokeConfirmAction")}
              hint={t("bot.share.tempLink.revokeConfirmNote")}
              actionVariant="quiet"
              actionSize="sm"
              disabled={props.disabled || revoking()}
              working={revoking()}
              onArm={() => setRevokeArmed(true)}
              onCancel={() => setRevokeArmed(false)}
              onConfirm={revokeLink}
            />
          </div>
        )}
      </Show>

      <Show when={error()}>
        {(message) => (
          <p class="field__error bot-share__error" role="alert" data-bot-share-temp-link-error>
            {message()}
          </p>
        )}
      </Show>
    </div>
  );
}
