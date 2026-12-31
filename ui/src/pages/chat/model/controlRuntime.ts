// The Bot's Screen and the User's takeover answers for one Chat page. A screen
// belongs to one Bot on one Computer, and only this client's own Take control
// creates an intent to withdraw: the shared wait may say another client
// accepted, and a bystander must not cancel that acceptance.

import type { Accessor, Setter } from "solid-js";
import { createEffect, createSignal, untrack } from "solid-js";
import type { Commands, ControlDecision, RunWait } from "@/shared/api";
import { t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { computerCanControl } from "./computer";
import type { RunStep } from "./runs";
import type { RuntimeEpochs } from "./runtimeEpochs";
import type { ScreenState } from "./screen";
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

export interface ControlRuntime {
  screenOpen: Accessor<boolean>;
  setScreenOpen: Setter<boolean>;
  // The phase the mounted Screen panel last reported, separate from whether
  // the panel is open. Null while no Screen is open or before its first report.
  screenState: Accessor<ScreenState | null>;
  reportScreenState(state: ScreenState): void;
  clearScreenState(): void;
  controlRequestClaim: Accessor<boolean>;
  setControlRequestClaim: Setter<boolean>;
  controlRequestIntent: Accessor<{ run: string; request: string } | null>;
  setControlRequestIntent: Setter<{ run: string; request: string } | null>;

  /** The revision of one request: a newer snapshot must win over an older answer. */
  revision(): number;
  revisionOf(run: string): number;
  bumpRevision(run: string): void;

  applyControlRequestState(run: string, decision: ControlDecision): void;
  controlRequestCanControl(localComputerId: string | null | undefined): boolean;
  controlRequestWasCancelled(run: string, request?: string): boolean;
  clearControlRequestCancellation(run: string): void;
  clearControlRequestIntent(run?: string): void;
  controlRequestUnavailableError(): { key: "chat.controlRequest.unavailable" };
  sendControlAnswer(
    run: string,
    request: string,
    takeControl: boolean,
    generation: number,
    unavailable?: boolean,
  ): Promise<ControlDecision | null>;
  decideControlRequest(
    run: string,
    takeControl: boolean,
    localComputerId?: string | null,
    unavailable?: boolean,
    localAssistance?: boolean,
  ): Promise<void>;
  cancelControlRequest(
    run: string,
    request: string,
    localComputerId: string | null | undefined,
  ): Promise<void>;
  reset(): void;
}

export function createControlRuntime(deps: TakeoverDeps): ControlRuntime {
  // The Bot's screen, open beside the Messages of the Chat on screen.
  const [screenOpen, setScreenOpenSignal] = createSignal(false);
  // What the open panel reports it is doing, so the Computer panel states the
  // real screen phase. Opening or closing the panel forgets the last report,
  // and a late report from a closed panel is ignored.
  const [screenState, setScreenState] = createSignal<ScreenState | null>(null);
  const setScreenOpen: Setter<boolean> = (value) => {
    const current = untrack(screenOpen);
    const next =
      typeof value === "function" ? (value as (previous: boolean) => boolean)(current) : value;
    if (next !== current) setScreenState(null);
    return setScreenOpenSignal(next);
  };
  const reportScreenState = (next: ScreenState): void => {
    if (!untrack(screenOpen)) return;
    setScreenState(next);
  };
  const clearScreenState = (): void => {
    setScreenState(null);
  };
  // The User accepted a takeover request: the panel claims the screen once its
  // picture is live, and the page forgets the request once it holds it.
  const [controlRequestClaim, setControlRequestClaim] = createSignal(false);
  // Only this client's own Take control creates an intent to withdraw.
  const [controlRequestIntent, setControlRequestIntent] = createSignal<{
    run: string;
    request: string;
  } | null>(null);
  // A control capability lost while Take control is in flight withdraws the
  // acceptance after that answer lands.
  const controlRequestCancellation: { current: { run: string; request: string } | null } = {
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
      setScreenState(null);
      setControlRequestClaim(false);
      setControlRequestIntent(null);
    },
  );
  // A takeover identity that changed while an attention read was in flight:
  // its newer answer wins over the older snapshot, whether it was confirmed or
  // withdrawn.
  let controlRequestRevision = 0;
  const controlRequestRevisions = new Map<string, number>();

  function applyControlRequestState(run: string, decision: ControlDecision): void {
    const waiting = decision.waiting ?? null;
    const intent = controlRequestIntent();
    if (
      intent?.run === run &&
      (waiting === null || waiting.request !== intent.request || waiting.answer === "not_now")
    ) {
      setControlRequestIntent(null);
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
    if (waiting.reason === "control_request") deps.rememberAnswerable(run, owner ?? "");
    else deps.forgetAnswerable(run);
    if (owner !== null) deps.holdChatRun(owner, run, "waiting");
  }

  function controlRequestCanControl(localComputerId: string | null | undefined): boolean {
    return computerCanControl(
      deps.chat.activeComputer,
      deps.chat.activeBot,
      deps.accountId() ?? "",
      localComputerId,
    );
  }

  function controlRequestWasCancelled(run: string, request?: string): boolean {
    const cancellation = controlRequestCancellation.current;
    return (
      cancellation !== null &&
      cancellation.run === run &&
      (request === undefined || cancellation.request === request)
    );
  }

  function clearControlRequestCancellation(run: string): void {
    if (controlRequestCancellation.current?.run === run) controlRequestCancellation.current = null;
  }

  function clearControlRequestIntent(run?: string): void {
    setControlRequestIntent((intent) =>
      intent !== null && (run === undefined || intent.run === run) ? null : intent,
    );
  }

  function controlRequestUnavailableError(): { key: "chat.controlRequest.unavailable" } {
    return { key: "chat.controlRequest.unavailable" };
  }

  async function sendControlAnswer(
    run: string,
    request: string,
    takeControl: boolean,
    generation: number,
    unavailable = false,
    handled = false,
  ): Promise<ControlDecision | null> {
    const decision = await deps.commands.command("control_decide", {
      run,
      request,
      take_control: takeControl,
      ...(handled ? { handled: true } : {}),
    });
    if (generation !== deps.epochs.run()) return null;
    applyControlRequestState(run, decision);
    if (unavailable) deps.updateShell({ error: controlRequestUnavailableError() });
    return decision;
  }

  // Answers one takeover request. The answer names the request it answers, so
  // a delayed press cannot answer a later Card. Hosted or controllable Local
  // Take control also opens the Bot's screen and claims it once its picture is
  // live; Local assistance records that the User finished the task directly.
  async function decideControlRequest(
    run: string,
    takeControl: boolean,
    localComputerId?: string | null,
    unavailable = false,
    localAssistance = false,
  ): Promise<void> {
    if (deps.chat.takeover) return;
    const request = deps.chat.waits[run]?.request ?? null;
    if (!request) {
      // A record written before a request had an identity cannot be answered
      // from this page; reloading the Chat reads a request it can name.
      deps.updateShell({ error: new Error(t("chat.controlRequest.stale")) });
      return;
    }
    // The Space refuses a Local screen that lost control, but accepting first
    // would leave the Run waiting for a claim this client cannot make.
    if (takeControl && !localAssistance && !controlRequestCanControl(localComputerId)) {
      deps.updateShell({ error: controlRequestUnavailableError() });
      return;
    }
    const generation = deps.epochs.run();
    const chat = deps.chat.activeChat;
    controlRequestCancellation.current = null;
    if (takeControl && !localAssistance) setControlRequestIntent({ run, request });
    deps.updateChat({ takeover: { run, request, takeControl } });
    deps.updateShell({ error: null });
    try {
      const decision = await sendControlAnswer(
        run,
        request,
        takeControl,
        generation,
        unavailable,
        localAssistance && takeControl,
      );
      if (!decision) return;
      if (localAssistance) {
        // The Space resolves a Local request without screen control as
        // handled. If an older or racing Space still accepted a claim, withdraw
        // it rather than leaving the Run waiting for a Screen this client
        // cannot open.
        if (takeControl && decision.status === "taking_control") {
          const waiting = deps.chat.waits[run];
          if (waiting?.request === request && waiting.answer === "take_control") {
            await sendControlAnswer(run, request, false, generation, true);
          }
          deps.updateShell({ error: controlRequestUnavailableError() });
        }
        return;
      }
      // Claim the screen only for the answer the User pressed on a request
      // that is still taking control.
      if (takeControl && decision.status === "taking_control") {
        const waiting = deps.chat.waits[run];
        const lost =
          controlRequestWasCancelled(run, request) || !controlRequestCanControl(localComputerId);
        if (lost) {
          // Withdraw an acceptance that cannot reach a Screen. Not now is
          // valid after Take control and resumes the Run without the User.
          if (waiting?.request === request && waiting.answer === "take_control") {
            await sendControlAnswer(run, request, false, generation, true);
          } else {
            deps.updateShell({ error: controlRequestUnavailableError() });
          }
          setControlRequestClaim(false);
          setScreenOpen(false);
          return;
        }
        if (chat && deps.chat.activeChat?.id === chat.id) {
          setControlRequestClaim(true);
          setScreenOpen(true);
        }
      }
    } catch (reason) {
      if (generation !== deps.epochs.run()) return;
      const lost = unavailable || controlRequestWasCancelled(run);
      if (takeControl && controlRequestWasCancelled(run, request)) {
        const waiting = deps.chat.waits[run];
        if (
          waiting?.reason === "control_request" &&
          waiting.request === request &&
          waiting.answer !== "not_now"
        ) {
          // The Space may have refused the acceptance because the grant had
          // already gone, or the answer may have been lost after it landed.
          // Not now is safe in both cases.
          try {
            await sendControlAnswer(run, request, false, generation, true);
            return;
          } catch (withdrawReason) {
            deps.updateShell({
              error: `${t("chat.controlRequest.unavailable")} ${messageFor(withdrawReason)}`,
            });
            return;
          }
        }
      }
      deps.updateShell({
        error: lost ? `${t("chat.controlRequest.unavailable")} ${messageFor(reason)}` : reason,
      });
    } finally {
      if (generation === deps.epochs.run()) {
        deps.updateChat({ takeover: null });
        clearControlRequestCancellation(run);
      }
    }
  }

  // The Chat page knows whether this desktop is the Computer itself. When that
  // identity or the daemon's grant changes, cancel an acceptance that can no
  // longer reach the Screen instead of leaving its Run waiting.
  async function cancelControlRequest(
    run: string,
    request: string,
    localComputerId: string | null | undefined,
  ): Promise<void> {
    const decision = untrack(() => {
      const intent = controlRequestIntent();
      if (!intent || intent.run !== run || intent.request !== request) return "ignore" as const;
      const waiting = deps.chat.waits[run];
      if (controlRequestCanControl(localComputerId)) return "ignore" as const;
      const pending = deps.chat.takeover;
      if (pending?.run === run && pending.request === request && pending.takeControl) {
        return "cancel-inflight" as const;
      }
      return waiting?.answer === "take_control" ? ("withdraw" as const) : ("ignore" as const);
    });
    if (decision === "ignore") return;
    if (decision === "cancel-inflight") {
      controlRequestCancellation.current = { run, request };
      deps.updateShell({ error: controlRequestUnavailableError() });
      return;
    }
    setControlRequestClaim(false);
    setScreenOpen(false);
    await untrack(() => decideControlRequest(run, false, localComputerId, true));
  }

  return {
    screenOpen,
    setScreenOpen,
    screenState,
    reportScreenState,
    clearScreenState,
    controlRequestClaim,
    setControlRequestClaim,
    controlRequestIntent,
    setControlRequestIntent,
    revision: () => controlRequestRevision,
    revisionOf: (run) => controlRequestRevisions.get(run) ?? 0,
    bumpRevision: (run) => {
      controlRequestRevisions.set(run, ++controlRequestRevision);
    },
    applyControlRequestState,
    controlRequestCanControl,
    controlRequestWasCancelled,
    clearControlRequestCancellation,
    clearControlRequestIntent,
    controlRequestUnavailableError,
    sendControlAnswer,
    decideControlRequest,
    cancelControlRequest,
    reset: () => {
      controlRequestRevisions.clear();
      controlRequestRevision = 0;
      setScreenState(null);
    },
  };
}
