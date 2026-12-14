// The Bot's Screen and the User's takeover answers for one Chat page. A screen
// belongs to one Bot on one Computer, and only this client's own Take control
// creates an intent to withdraw: the shared wait may say another client
// accepted, and a bystander must not cancel that acceptance.

import type { Accessor, Setter } from "solid-js";
import { createEffect, createSignal, untrack } from "solid-js";
import type { Commands, RunWait, TakeoverDecision } from "@/shared/api";
import { t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { computerCanControl } from "./computer";
import type { RunStep } from "./runs";
import type { RuntimeEpochs } from "./runtimeEpochs";
import type { ChatState } from "./store";

export interface TakeoverDeps {
  commands: Commands;
  epochs: RuntimeEpochs;
  chat: ChatState;
  activeId: Accessor<string | null>;
  accountId: Accessor<string | null>;
  updateChat(patch: Partial<ChatState>): void;
  updateShell(patch: { error?: unknown }): void;
  chatOf(run: string): string | undefined;
  rememberAnswerable(id: string, conversation: string): void;
  forgetAnswerable(id: string | null): void;
  setWait(run: string, waiting: RunWait | null): void;
  holdChatRun(chat: string, run: string, step: RunStep): void;
  resumeScreenWait(run: string): void;
}

export interface TakeoverRuntime {
  screenOpen: Accessor<boolean>;
  setScreenOpen: Setter<boolean>;
  takeoverClaim: Accessor<boolean>;
  setTakeoverClaim: Setter<boolean>;
  takeoverIntent: Accessor<{ run: string; request: string } | null>;
  setTakeoverIntent: Setter<{ run: string; request: string } | null>;

  /** The revision of one request: a newer snapshot must win over an older answer. */
  revision(): number;
  revisionOf(run: string): number;
  bumpRevision(run: string): void;

  applyTakeoverState(run: string, decision: TakeoverDecision): void;
  takeoverCanControl(localComputerId: string | null | undefined): boolean;
  takeoverWasCancelled(run: string, request?: string): boolean;
  clearTakeoverCancellation(run: string): void;
  clearTakeoverIntent(run?: string): void;
  takeoverUnavailableError(): { key: "chat.takeover.unavailable" };
  sendTakeoverAnswer(
    run: string,
    request: string,
    takeControl: boolean,
    generation: number,
    unavailable?: boolean,
  ): Promise<TakeoverDecision | null>;
  decideTakeover(
    run: string,
    takeControl: boolean,
    localComputerId?: string | null,
    unavailable?: boolean,
  ): Promise<void>;
  cancelTakeover(
    run: string,
    request: string,
    localComputerId: string | null | undefined,
  ): Promise<void>;
  reset(): void;
}

export function createTakeoverRuntime(deps: TakeoverDeps): TakeoverRuntime {
  // The Bot's screen, open beside the Messages of the Chat on screen.
  const [screenOpen, setScreenOpen] = createSignal(false);
  // The User accepted a takeover request: the panel claims the screen once its
  // picture is live, and the page forgets the request once it holds it.
  const [takeoverClaim, setTakeoverClaim] = createSignal(false);
  // Only this client's own Take control creates an intent to withdraw.
  const [takeoverIntent, setTakeoverIntent] = createSignal<{
    run: string;
    request: string;
  } | null>(null);
  // A control capability lost while Take control is in flight withdraws the
  // acceptance after that answer lands.
  const takeoverCancellation: { current: { run: string; request: string } | null } = {
    current: null,
  };
  // A screen belongs to one Bot on one Computer: another Chat, or the same Chat
  // moved to another Computer, closes the panel rather than showing a desktop
  // the Bot no longer works on.
  let screenComputer = "";
  createEffect(
    () =>
      `${deps.activeId() ?? ""}/${deps.chat.activeComputer?.id ?? ""}/${deps.chat.activeComputer?.kind ?? ""}/${deps.chat.activeComputer?.screen === true}`,
    (key) => {
      if (key === screenComputer) return;
      screenComputer = key;
      setScreenOpen(false);
      setTakeoverClaim(false);
      setTakeoverIntent(null);
    },
  );
  // A takeover identity that changed while an attention read was in flight:
  // its newer answer wins over the older snapshot, whether it was confirmed or
  // withdrawn.
  let takeoverRevision = 0;
  const takeoverRevisions = new Map<string, number>();

  function applyTakeoverState(run: string, decision: TakeoverDecision): void {
    const waiting = decision.waiting ?? null;
    const intent = takeoverIntent();
    if (
      intent?.run === run &&
      (waiting === null || waiting.request !== intent.request || waiting.answer === "not_now")
    ) {
      setTakeoverIntent(null);
    }
    if (waiting === null) {
      // The request is over and the Run works again.
      deps.forgetAnswerable(run);
      deps.resumeScreenWait(run);
      return;
    }
    // The answer names the wait the Space still holds for this User, so it is
    // answerable until a later read says otherwise.
    deps.setWait(run, waiting);
    const owner = deps.chatOf(run) ?? deps.chat.activeChat?.id ?? null;
    if (waiting.reason === "takeover") deps.rememberAnswerable(run, owner ?? "");
    else deps.forgetAnswerable(run);
    if (owner !== null) deps.holdChatRun(owner, run, "waiting");
  }

  function takeoverCanControl(localComputerId: string | null | undefined): boolean {
    return computerCanControl(
      deps.chat.activeComputer,
      deps.chat.activeBot,
      deps.accountId() ?? "",
      localComputerId,
    );
  }

  function takeoverWasCancelled(run: string, request?: string): boolean {
    const cancellation = takeoverCancellation.current;
    return (
      cancellation !== null &&
      cancellation.run === run &&
      (request === undefined || cancellation.request === request)
    );
  }

  function clearTakeoverCancellation(run: string): void {
    if (takeoverCancellation.current?.run === run) takeoverCancellation.current = null;
  }

  function clearTakeoverIntent(run?: string): void {
    setTakeoverIntent((intent) =>
      intent !== null && (run === undefined || intent.run === run) ? null : intent,
    );
  }

  function takeoverUnavailableError(): { key: "chat.takeover.unavailable" } {
    return { key: "chat.takeover.unavailable" };
  }

  async function sendTakeoverAnswer(
    run: string,
    request: string,
    takeControl: boolean,
    generation: number,
    unavailable = false,
  ): Promise<TakeoverDecision | null> {
    const decision = await deps.commands.command("takeover_decide", {
      run,
      request,
      take_control: takeControl,
    });
    if (generation !== deps.epochs.run()) return null;
    applyTakeoverState(run, decision);
    if (unavailable) deps.updateShell({ error: takeoverUnavailableError() });
    return decision;
  }

  // Answers one takeover request. The answer names the request it answers, so
  // a delayed press cannot answer a later Card. Take control also opens the
  // Bot's screen and claims it once its picture is live.
  async function decideTakeover(
    run: string,
    takeControl: boolean,
    localComputerId?: string | null,
    unavailable = false,
  ): Promise<void> {
    if (deps.chat.takeover) return;
    const request = deps.chat.waits[run]?.request ?? null;
    if (!request) {
      // A record written before a request had an identity cannot be answered
      // from this page; reloading the Chat reads a request it can name.
      deps.updateShell({ error: new Error(t("chat.takeover.stale")) });
      return;
    }
    // The Space refuses a Local screen that lost control, but accepting first
    // would leave the Run waiting for a claim this client cannot make.
    if (takeControl && !takeoverCanControl(localComputerId)) {
      deps.updateShell({ error: takeoverUnavailableError() });
      return;
    }
    const generation = deps.epochs.run();
    const chat = deps.chat.activeChat;
    takeoverCancellation.current = null;
    if (takeControl) setTakeoverIntent({ run, request });
    deps.updateChat({ takeover: { run, request, takeControl } });
    deps.updateShell({ error: null });
    try {
      const decision = await sendTakeoverAnswer(run, request, takeControl, generation, unavailable);
      if (!decision) return;
      // Claim the screen only for the answer the User pressed on a request
      // that is still taking control.
      if (takeControl && decision.status === "taking_control") {
        const waiting = deps.chat.waits[run];
        const lost = takeoverWasCancelled(run, request) || !takeoverCanControl(localComputerId);
        if (lost) {
          // Withdraw an acceptance that cannot reach a Screen. Not now is
          // valid after Take control and resumes the Run without the User.
          if (waiting?.request === request && waiting.answer === "take_control") {
            await sendTakeoverAnswer(run, request, false, generation, true);
          } else {
            deps.updateShell({ error: takeoverUnavailableError() });
          }
          setTakeoverClaim(false);
          setScreenOpen(false);
          return;
        }
        if (chat && deps.chat.activeChat?.id === chat.id) {
          setTakeoverClaim(true);
          setScreenOpen(true);
        }
      }
    } catch (reason) {
      if (generation !== deps.epochs.run()) return;
      const lost = unavailable || takeoverWasCancelled(run);
      if (takeControl && takeoverWasCancelled(run, request)) {
        const waiting = deps.chat.waits[run];
        if (
          waiting?.reason === "takeover" &&
          waiting.request === request &&
          waiting.answer !== "not_now"
        ) {
          // The Space may have refused the acceptance because the grant had
          // already gone, or the answer may have been lost after it landed.
          // Not now is safe in both cases.
          try {
            await sendTakeoverAnswer(run, request, false, generation, true);
            return;
          } catch (withdrawReason) {
            deps.updateShell({
              error: `${t("chat.takeover.unavailable")} ${messageFor(withdrawReason)}`,
            });
            return;
          }
        }
      }
      deps.updateShell({
        error: lost ? `${t("chat.takeover.unavailable")} ${messageFor(reason)}` : reason,
      });
    } finally {
      if (generation === deps.epochs.run()) {
        deps.updateChat({ takeover: null });
        clearTakeoverCancellation(run);
      }
    }
  }

  // The Chat page knows whether this desktop is the Computer itself. When that
  // identity or the daemon's grant changes, cancel an acceptance that can no
  // longer reach the Screen instead of leaving its Run waiting.
  async function cancelTakeover(
    run: string,
    request: string,
    localComputerId: string | null | undefined,
  ): Promise<void> {
    const decision = untrack(() => {
      const intent = takeoverIntent();
      if (!intent || intent.run !== run || intent.request !== request) return "ignore" as const;
      const waiting = deps.chat.waits[run];
      if (takeoverCanControl(localComputerId)) return "ignore" as const;
      const pending = deps.chat.takeover;
      if (pending?.run === run && pending.request === request && pending.takeControl) {
        return "cancel-inflight" as const;
      }
      return waiting?.answer === "take_control" ? ("withdraw" as const) : ("ignore" as const);
    });
    if (decision === "ignore") return;
    if (decision === "cancel-inflight") {
      takeoverCancellation.current = { run, request };
      deps.updateShell({ error: takeoverUnavailableError() });
      return;
    }
    setTakeoverClaim(false);
    setScreenOpen(false);
    await untrack(() => decideTakeover(run, false, localComputerId, true));
  }

  return {
    screenOpen,
    setScreenOpen,
    takeoverClaim,
    setTakeoverClaim,
    takeoverIntent,
    setTakeoverIntent,
    revision: () => takeoverRevision,
    revisionOf: (run) => takeoverRevisions.get(run) ?? 0,
    bumpRevision: (run) => {
      takeoverRevisions.set(run, ++takeoverRevision);
    },
    applyTakeoverState,
    takeoverCanControl,
    takeoverWasCancelled,
    clearTakeoverCancellation,
    clearTakeoverIntent,
    takeoverUnavailableError,
    sendTakeoverAnswer,
    decideTakeover,
    cancelTakeover,
    reset: () => {
      takeoverRevisions.clear();
      takeoverRevision = 0;
    },
  };
}
