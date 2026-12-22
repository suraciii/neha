// The owner's public template link status, shared by every surface that shows
// it: the Chat card, the review drawer, and the Bot settings panel. Status is
// read once per owned Bot where the Space serves public links, refreshed after
// a publish, revoke, or delete, and never read for a Local or non-serving
// Space, another reader, or the Primary Bot.
import { type Accessor, createEffect, createSignal, untrack } from "solid-js";
import type { Account, Bot, BotTemplateStatusResult, Commands } from "@/shared/api";
import { botTemplateStatus } from "./botTemplate";

export interface TemplateLinksDeps {
  commands: Commands;
  account: Accessor<Account | null>;
  publicPagesEnabled: Accessor<boolean>;
  bots: Accessor<Bot[]>;
}

export interface TemplateLinks {
  // The last status answer for one Bot, or undefined when no answer was read
  // or the read failed. A defined value whose fields are absent means the Bot
  // never published.
  statusOf(bot: string): BotTemplateStatusResult | undefined;
  // Reads one Bot's status again and resolves once the shared map holds the
  // answer. Rejects when the Space refuses the read, so a caller that just
  // published can report the failed refresh instead of claiming success.
  refresh(bot: string): Promise<void>;
  // Drops one Bot's status and ignores any read still in flight (a deleted
  // Bot).
  forget(bot: string): void;
}

export function createTemplateLinks(deps: TemplateLinksDeps): TemplateLinks {
  const [statuses, setStatuses] = createSignal<Record<string, BotTemplateStatusResult>>({});
  // Each Bot's newest request number: an older answer never overwrites a newer
  // one, and a forget cancels the request it supersedes.
  const latest = new Map<string, number>();
  // A session or deployment change invalidates every answer still in flight.
  let epoch = 0;

  const findBot = (bot: string) => deps.bots().find((known) => known.id === bot);

  function eligible(bot: Bot | undefined): boolean {
    const account = deps.account();
    return (
      account !== null &&
      deps.publicPagesEnabled() &&
      bot !== undefined &&
      bot.owner === account.id &&
      bot.primary !== true
    );
  }

  function remove(bot: string): void {
    setStatuses((previous) => {
      if (!(bot in previous)) return previous;
      const next = { ...previous };
      delete next[bot];
      return next;
    });
  }

  function forget(bot: string): void {
    latest.delete(bot);
    remove(bot);
  }

  function refresh(bot: string): Promise<void> {
    if (!eligible(findBot(bot))) {
      remove(bot);
      return Promise.resolve();
    }
    const currentEpoch = epoch;
    const request = (latest.get(bot) ?? 0) + 1;
    latest.set(bot, request);
    return botTemplateStatus(deps.commands, { bot })
      .then((status) => {
        if (currentEpoch !== epoch || latest.get(bot) !== request) return;
        // The Bot may have been deleted or the session ended while the read
        // was in flight; a stale answer never enters the shared map.
        if (!eligible(findBot(bot))) {
          remove(bot);
          return;
        }
        setStatuses((previous) => ({ ...previous, [bot]: status }));
      })
      .catch((reason: unknown) => {
        // A failed read keeps the last answer this session saw: an initial
        // failure leaves no entry (PR1 offline download), while a refresh
        // failure after a write keeps the row the reader was looking at and
        // lets the caller report the refusal in place.
        if (currentEpoch !== epoch || latest.get(bot) !== request) return;
        throw reason;
      });
  }

  createEffect(
    () => {
      const enabled = deps.publicPagesEnabled();
      const account = deps.account();
      const bots = deps.bots();
      // Read the store's fields in the compute function, where tracking works,
      // so the effect receives plain identifiers and owned Bot ids.
      const owned =
        !enabled || account === null
          ? []
          : bots
              .filter((bot) => bot.owner === account.id && bot.primary !== true)
              .map((bot) => bot.id);
      return { enabled, accountId: account?.id ?? null, owned };
    },
    ({ enabled, accountId, owned }) => {
      if (!enabled || accountId === null) {
        epoch += 1;
        latest.clear();
        if (Object.keys(untrack(statuses)).length > 0) setStatuses({});
        return;
      }
      const ids = new Set(owned);
      const previous = untrack(statuses);
      const stale = Object.keys(previous).filter((id) => !ids.has(id));
      if (stale.length > 0) {
        setStatuses((current) => {
          const next = { ...current };
          for (const id of stale) delete next[id];
          return next;
        });
      }
      for (const id of owned) {
        if (!(id in previous)) void untrack(() => refresh(id)).catch(() => {});
      }
    },
  );

  return {
    statusOf: (bot) => statuses()[bot],
    refresh,
    forget,
  };
}
