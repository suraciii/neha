// The Share sheet's copy pane: it reads the Bot's newest safe staged draft
// through `bot_template_export({ bot })`, then shows the compact review. When
// no draft exists it offers the guarded prepare action instead of sending the
// curation prompt or exporting the Bot's live fields on its own.

import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import { type Bot, type BotTemplateStatusResult, type Commands, ProtocolError } from "@/shared/api";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import {
  type BotTemplate,
  botTemplateExport,
  downloadBotTemplateBytes,
  parseBotTemplateBytes,
  type TemplateSecretHit,
  templateErrorText,
} from "../../model/botTemplate";
import BotTemplateDraftReview from "../BotTemplateDraftReview";
import "./BotShareCopy.css";

export interface BotShareCopyProps {
  bot: Bot;
  commands: Commands;
  onPrepare: () => void;
  onClose: () => void;
  // The pane stays mounted across a tab switch so unsaved review edits
  // survive; only an active pane reads the stored draft.
  active?: boolean;
  onBusyChange?: (busy: boolean) => void;
  // The owner's shared public link status; absent on a Local or non-serving
  // Space and for a reader who is not the owner.
  publicPagesEnabled?: boolean;
  templateLink?: BotTemplateStatusResult | null;
  // Re-reads the shared link status after a publish from this review.
  onPublished?: () => Promise<void> | void;
}

interface LoadedDraft {
  file: string;
  template: BotTemplate;
  warnings: TemplateSecretHit[];
}

// PR1's stored-draft export refuses a missing draft with the same not-found
// code as other absent records; the message names the missing template draft.
function isMissingDraft(reason: unknown): boolean {
  return reason instanceof ProtocolError && reason.code === "not_found";
}

export default function BotShareCopy(props: BotShareCopyProps) {
  const [loading, setLoading] = createSignal(true);
  const [missingDraft, setMissingDraft] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [loaded, setLoaded] = createSignal<LoadedDraft | null>(null);
  let generation = 0;
  let preparing = false;
  let loadedBot: string | null = null;
  const active = () => props.active ?? true;
  onCleanup(() => {
    generation += 1;
  });

  function load(botId: string, commands: Commands): void {
    const current = ++generation;
    setLoading(true);
    setMissingDraft(false);
    setError(null);
    setLoaded(null);
    void (async () => {
      try {
        // No `file` and no `raw`: the Space resolves the newest draft the Bot
        // staged in its owner's 1:1 Chat and returns that stored file.
        const exported = await botTemplateExport(commands, { bot: botId });
        if (current !== generation) return;
        const bytes = await downloadBotTemplateBytes(exported.file);
        if (current !== generation) return;
        const template = parseBotTemplateBytes(bytes);
        if (template === null) {
          setError(t("bot.sendCopy.loadFailed"));
          return;
        }
        setLoaded({ file: exported.file, template, warnings: exported.warnings });
      } catch (reason) {
        if (current !== generation) return;
        if (isMissingDraft(reason)) setMissingDraft(true);
        else setError(templateErrorText(reason));
      } finally {
        if (current === generation) setLoading(false);
      }
    })();
  }

  createEffect(
    () => ({ bot: props.bot.id, commands: props.commands, active: active() }),
    (state) => {
      if (!state.active) return;
      if (loadedBot === state.bot) return;
      loadedBot = state.bot;
      load(state.bot, state.commands);
    },
  );

  function prepare(): void {
    if (preparing) return;
    preparing = true;
    props.onPrepare();
    props.onClose();
  }

  const botDescription = () => props.bot.description ?? "";
  const state = () =>
    loading() ? "loading" : missingDraft() ? "empty" : error() ? "error" : "review";

  return (
    <Show
      when={loaded()}
      fallback={
        <>
          <div
            class="dialog__body bot-share-copy__body"
            data-bot-copy
            data-bot-copy-state={state()}
          >
            <div class="bot-share-copy__identity">
              <BotAvatar name={props.bot.name} picture={props.bot.picture ?? null} size="lg" />
              <div class="bot-share-copy__who">
                <h3 class="bot-share-copy__name">{props.bot.name}</h3>
                <Show when={botDescription().trim() !== ""}>
                  <p class="bot-share-copy__description">{botDescription()}</p>
                </Show>
              </div>
            </div>
            <Show when={loading()}>
              <p class="bot-share-copy__status" role="status">
                {t("bot.sendCopy.loading")}
              </p>
            </Show>
            <Show when={missingDraft()}>
              <p class="bot-share-copy__status" role="status" data-bot-copy-empty>
                {t("bot.sendCopy.noDraft")}
              </p>
            </Show>
            <Show when={error()}>
              {(message) => (
                <p class="field__error" role="alert" data-bot-copy-error>
                  {message()}
                </p>
              )}
            </Show>
          </div>
          <Show when={missingDraft() || error() !== null}>
            <footer class="dialog__foot bot-share-copy__foot">
              <Show when={missingDraft()}>
                <Button
                  variant="primary"
                  wide
                  disabled={loading()}
                  data-bot-copy-prepare
                  onClick={prepare}
                >
                  {t("bot.sendCopy.prepare", { name: props.bot.name })}
                </Button>
              </Show>
              <Show when={error() !== null}>
                <Button
                  variant="primary"
                  wide
                  data-bot-copy-retry
                  onClick={() => {
                    loadedBot = props.bot.id;
                    load(props.bot.id, props.commands);
                  }}
                >
                  {t("common.retry")}
                </Button>
              </Show>
            </footer>
          </Show>
        </>
      }
    >
      {(draft) => (
        <BotTemplateDraftReview
          bot={props.bot.id}
          commands={props.commands}
          template={draft().template}
          warnings={draft().warnings}
          picture={props.bot.picture ?? null}
          onBusyChange={props.onBusyChange}
          file={draft().file}
          publicPagesEnabled={props.publicPagesEnabled}
          templateLink={props.templateLink}
          onPublished={props.onPublished}
        />
      )}
    </Show>
  );
}
