//! The preferences, notification, and attention slice of the fake Space: state, reset, and commands.

import type {
  ApprovalExceptionView,
  ApprovalMode,
  BoardTaskOutcome,
  CommandResultMap,
  ComputerUpdateNotice,
  DigestSnapshotResult,
  EffectiveReviewModel,
  InFlightMode,
  NotificationList,
  NotificationScope,
  SummonAttentionItem,
  TaskRequestAttentionItem,
} from "@/shared/api";
import type { FakeContext } from "./context";
import type { FakeSpace } from "./state";

export function preferencesState() {
  return {
    // The recent unread Board Task outcomes attention_list answers, and what the
    // digest snapshot reads. Tests set the outcomes and may override any snapshot
    // field; a call with fewer than two items answers no summary.
    recentOutcomes: [] as BoardTaskOutcome[],
    digestSeenAt: null as string | null,
    digestSnapshot: null as Partial<DigestSnapshotResult> | null,
    digestCalls: 0,
    digestAcks: 0,
    // The Local Computers the Space reports as needing an update or having
    // one available, as attention_list and digest_snapshot carry them.
    computerUpdateNotices: [] as ComputerUpdateNotice[],
    // The triage deck's soft summons, blocked/failed Task requests, and an
    // optional override for the authoritative waiting_requests count.
    attentionSummons: [] as SummonAttentionItem[],
    attentionTaskRequests: [] as TaskRequestAttentionItem[],
    waitingRequestsOverride: null as number | null,
    notificationMutes: [] as { scope: NotificationScope; muted: boolean }[],
    // The signed-in User's sending preference, and the mode each send named.
    inFlightMode: "steer" as InFlightMode,
    // How often the signed-in User's Bots ask before acting.
    approvalMode: "standard" as ApprovalMode,
    // The Space's recorded review Model choice, and the Model Auto review uses.
    reviewModelConfigured: null as string | null,
    reviewModelEffective: null as EffectiveReviewModel | null,
    reviewModelAvailable: null as boolean | null,
    // The review Model choices the Space was asked to store.
    reviewModelSets: [] as (string | null)[],
    // The User's own plain-language approval exceptions. The built-in payment
    // row is synthesized by `effectiveApprovalExceptions` when no stored row
    // turns it off; custom rows live here in creation order.
    approvalExceptions: [] as ApprovalExceptionView[],
    // The exception writes the Space was asked for, in order.
    exceptionAdds: [] as { effect: "ask" | "allow"; text: string }[],
    exceptionRemoves: [] as string[],
    exceptionToggles: [] as { id: string; enabled: boolean }[],
    // An older Space that predates review Models in preference_list omits the
    // two fields while still answering the older ones.
    omitReviewModelFields: false,
    storedNotificationMutes: [] as NotificationList["mutes"],
    presenceReports: [] as { active: boolean; conversation: string | null }[],
  };
}

export function resetPreferences(space: FakeSpace): void {
  space.inFlightMode = "steer";
  space.approvalMode = "standard";
  space.reviewModelConfigured = null;
  space.reviewModelEffective = null;
  space.reviewModelAvailable = null;
  space.reviewModelSets = [];
  space.approvalExceptions = [];
  space.exceptionAdds = [];
  space.exceptionRemoves = [];
  space.exceptionToggles = [];
  space.recentOutcomes = [];
  space.digestSeenAt = null;
  space.digestSnapshot = null;
  space.digestCalls = 0;
  space.digestAcks = 0;
  space.computerUpdateNotices = [];
  space.attentionSummons = [];
  space.attentionTaskRequests = [];
  space.waitingRequestsOverride = null;
  space.omitReviewModelFields = false;
  space.notificationMutes = [];
  space.storedNotificationMutes = [];
  space.presenceReports = [];
}

// The effective list the Space answers with: the built-in payment confirmation
// is always present (enabled unless a stored row turns it off), followed by
// the User's custom exceptions ordered by creation time.
export function effectiveApprovalExceptions(space: FakeSpace): ApprovalExceptionView[] {
  const stored = space.approvalExceptions;
  const builtin = stored.find((exception) => exception.id === "builtin:payments") ?? {
    id: "builtin:payments",
    effect: "ask" as const,
    text: "",
    enabled: true,
    created_at: 0,
  };
  const custom = stored
    .filter((exception) => exception.id !== "builtin:payments")
    .sort((left, right) => left.created_at - right.created_at)
    .map((exception) => ({ ...exception }));
  return [{ ...builtin }, ...custom];
}

export function preferencesCommand(ctx: FakeContext, name: string, args: unknown): unknown {
  const { space, account, emit, fakeAttentionItems, fakeWaitingCount } = ctx;
  switch (name) {
    case "preference_list":
      if (space.omitReviewModelFields) {
        return {
          in_flight_mode: space.inFlightMode,
          approval_mode: space.approvalMode,
          auto_review_available: space.reviewModelAvailable ?? space.reviewModelEffective !== null,
          approval_exceptions: effectiveApprovalExceptions(space),
        } as CommandResultMap["preference_list"];
      }
      return {
        in_flight_mode: space.inFlightMode,
        approval_mode: space.approvalMode,
        auto_review_available: space.reviewModelAvailable ?? space.reviewModelEffective !== null,
        review_model_configured: space.reviewModelConfigured,
        review_model_effective: space.reviewModelEffective
          ? { ...space.reviewModelEffective }
          : null,
        approval_exceptions: effectiveApprovalExceptions(space),
      } satisfies CommandResultMap["preference_list"];
    case "preference_set": {
      const mode = (args as { in_flight_mode: InFlightMode }).in_flight_mode;
      space.inFlightMode = mode;
      return {
        user: account.id,
        in_flight_mode: mode,
      } satisfies CommandResultMap["preference_set"];
    }
    case "preference_approval_mode_set": {
      const mode = (args as { approval_mode: ApprovalMode }).approval_mode;
      space.approvalMode = mode;
      return {
        user: account.id,
        approval_mode: mode,
      } satisfies CommandResultMap["preference_approval_mode_set"];
    }
    case "space_review_model_set": {
      const asked = args as { model: string | null };
      space.reviewModelSets.push(asked.model);
      space.reviewModelConfigured = asked.model;
      if (asked.model !== null) {
        const chosen = space.models.find((known) => known.id === asked.model);
        space.reviewModelEffective = {
          id: asked.model,
          name: chosen ? chosen.name : asked.model,
          source: "space",
        };
      } else {
        const fallback = space.models.find((known) => known.is_default) ?? space.models[0] ?? null;
        space.reviewModelEffective = fallback
          ? {
              id: fallback.id,
              name: fallback.name,
              source: "default",
            }
          : null;
      }
      return { model: asked.model } satisfies CommandResultMap["space_review_model_set"];
    }
    case "approval_exception_add": {
      const asked = args as { effect: "ask" | "allow"; text: string };
      const text = asked.text.trim();
      if (text === "") throw new Error("an approval exception needs text");
      if (Array.from(text).length > 200) throw new Error("an approval exception is too long");
      space.exceptionAdds.push({ effect: asked.effect, text });
      const created_at =
        space.approvalExceptions.reduce(
          (latest, exception) => Math.max(latest, exception.created_at),
          0,
        ) + 1;
      const added: ApprovalExceptionView = {
        id: `exception-${space.exceptionAdds.length}`,
        effect: asked.effect,
        text,
        enabled: true,
        created_at,
      };
      space.approvalExceptions = [...space.approvalExceptions, added];
      emit("neha.approval_exception.added", {
        user: account.id,
        id: added.id,
        effect: added.effect,
        text: added.text,
        enabled: added.enabled,
        created_at: added.created_at,
      });
      return {
        approval_exceptions: effectiveApprovalExceptions(space),
      } satisfies CommandResultMap["approval_exception_add"];
    }
    case "approval_exception_remove": {
      const asked = args as { id: string };
      if (!space.approvalExceptions.some((exception) => exception.id === asked.id)) {
        throw new Error("no such approval exception");
      }
      space.exceptionRemoves.push(asked.id);
      space.approvalExceptions = space.approvalExceptions.filter(
        (exception) => exception.id !== asked.id,
      );
      emit("neha.approval_exception.removed", { user: account.id, id: asked.id });
      return {
        approval_exceptions: effectiveApprovalExceptions(space),
      } satisfies CommandResultMap["approval_exception_remove"];
    }
    case "approval_exception_toggle": {
      const asked = args as { id: string; enabled: boolean };
      space.exceptionToggles.push({ id: asked.id, enabled: asked.enabled });
      if (asked.id === "builtin:payments") {
        const existing = space.approvalExceptions.find(
          (exception) => exception.id === "builtin:payments",
        );
        if (existing) {
          space.approvalExceptions = space.approvalExceptions.map((exception) =>
            exception.id === "builtin:payments"
              ? { ...exception, enabled: asked.enabled }
              : exception,
          );
        } else {
          space.approvalExceptions = [
            ...space.approvalExceptions,
            {
              id: "builtin:payments",
              effect: "ask",
              text: "",
              enabled: asked.enabled,
              created_at: 0,
            },
          ];
        }
      } else {
        if (!space.approvalExceptions.some((exception) => exception.id === asked.id)) {
          throw new Error("no such approval exception");
        }
        space.approvalExceptions = space.approvalExceptions.map((exception) =>
          exception.id === asked.id ? { ...exception, enabled: asked.enabled } : exception,
        );
      }
      emit("neha.approval_exception.toggled", {
        user: account.id,
        id: asked.id,
        enabled: asked.enabled,
      });
      return {
        approval_exceptions: effectiveApprovalExceptions(space),
      } satisfies CommandResultMap["approval_exception_toggle"];
    }
    case "attention_list": {
      // The Space derives one L1 list from live state; the fake answers the
      // waiting items its fixtures hold using the same authority rules.
      const rawItems = fakeAttentionItems(account.id);
      const items = space.legacyAttention
        ? rawItems.map((item) => {
            const { conversation_kind: _kind, ...rest } = item;
            return rest as typeof item;
          })
        : rawItems;
      const waiting = space.waitingRequestsOverride ?? fakeWaitingCount();
      const result: CommandResultMap["attention_list"] = {
        items,
        recent_outcomes: space.recentOutcomes,
        digest_seen_at: space.digestSeenAt,
        computer_updates: space.computerUpdateNotices,
      };
      // Match the real answer's serde omission: empty summons/task_requests
      // and a zero waiting_requests are absent on the wire, so a modern zero
      // cannot be told apart from an older Space by empty arrays alone.
      if (!space.legacyAttention) {
        if (space.attentionSummons.length > 0) result.summons = space.attentionSummons;
        if (space.attentionTaskRequests.length > 0)
          result.task_requests = space.attentionTaskRequests;
        if (waiting > 0) result.waiting_requests = waiting;
      }
      return result;
    }
    case "digest_snapshot": {
      space.digestCalls += 1;
      const waiting = space.waitingRequestsOverride ?? fakeWaitingCount({ includeMuted: true });
      const unread = space.recentOutcomes.length;
      const backlog = waiting + unread;
      const base: DigestSnapshotResult = {
        waiting,
        unread_outcomes: unread,
        backlog,
        summary: backlog >= 2 ? `目前有 ${backlog} 项待处理进展。` : null,
        summary_source: backlog >= 2 ? "fallback" : null,
        fingerprint:
          backlog >= 2
            ? `fake-${backlog}-${space.recentOutcomes.map((outcome) => outcome.task).join("-")}`
            : null,
        computer_updates: space.computerUpdateNotices,
      };
      return { ...base, ...space.digestSnapshot } satisfies CommandResultMap["digest_snapshot"];
    }
    case "digest_ack": {
      space.digestAcks += 1;
      space.digestSeenAt = "2026-01-01T00:00:00.000Z";
      const upTo = (args as { up_to_seq?: string } | undefined)?.up_to_seq;
      // An explicit cursor keeps a newer outcome unread; the old no-args
      // shape still marks everything seen.
      space.recentOutcomes =
        upTo === undefined
          ? []
          : space.recentOutcomes.filter((outcome) => {
              try {
                return BigInt(outcome.seq) > BigInt(upTo);
              } catch {
                return false;
              }
            });
      return {
        seen_at: space.digestSeenAt,
      } satisfies CommandResultMap["digest_ack"];
    }
  }
  throw new Error(`the fake Space cannot answer ${name}`);
}
