// A Local Computer's update, rendered where its owner reads the machine: the
// Chat's Computer panel and Settings → Computers. The owner starts a one-click
// update from here, follows its stages, and reads how it ended; a machine that
// can only be updated by hand says why, with the command that works on it when
// one exists. The owner also chooses how the Space updates the machine later.
// The Space clears the update path from everyone but the owner, so a reader who
// is not the owner sees neither the controls nor the reasons.
import type { JSX } from "@solidjs/web";
import { children, createMemo, createSignal, Show } from "solid-js";
import type { Computer, ComputerUpdatePolicy } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  type ComputerUpdateFollow,
  type ComputerUpdateOutcome,
  canApplyComputerUpdate,
  canEditComputerUpdatePolicy,
  computerManualOnlyReason,
  computerManualUpdateCommand,
  computerUpdateIdentityOf,
  computerUpdateMessage,
  computerUpdateOutcomeOf,
  computerUpdateProgressText,
  effectiveComputerUpdatePolicy,
  sanitizeComputerUpdateMessage,
} from "@/shared/lib/computers";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import CopyableValue from "@/shared/ui/CopyableValue";
import Meter from "@/shared/ui/Meter";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import "./ComputerUpdate.css";

// How the update the reader is told about ended, and the detail it carried.
interface Ended {
  outcome: ComputerUpdateOutcome;
  message: string | null;
}

function outcomeText(outcome: ComputerUpdateOutcome): string {
  switch (outcome) {
    case "succeeded":
      return t("computer.update.outcome.succeeded");
    case "rolled_back":
      return t("computer.update.outcome.rolledBack");
    case "failed":
      return t("computer.update.outcome.failed");
    case "handed_off":
      return t("computer.update.outcome.handedOff");
    case "unfinished":
      return t("computer.update.outcome.unfinished");
    case "timeout":
      return t("computer.update.outcome.timeout");
  }
}

// A rollback or failure is an error to act on, a stopped update a warning, and
// an update still running on its own a notice.
function outcomeTone(outcome: ComputerUpdateOutcome): "success" | "error" | "warning" | "info" {
  if (outcome === "succeeded") return "success";
  if (outcome === "rolled_back" || outcome === "failed") return "error";
  if (outcome === "unfinished") return "warning";
  return "info";
}

export function ComputerUpdateControls(props: {
  computer: () => Computer;
  accountId: string;
  follow: ComputerUpdateFollow;
  // A quiet action the surface offers beside the update button, such as the
  // way to hide one available-update hint.
  children?: JSX.Element;
}) {
  const computer = props.computer;
  const id = () => computer().id;
  const beside = children(() => props.children);

  // The update in flight: the one this page started, or one the Space started
  // on its own. The Computer's own report names the stage while it has one.
  const updating = () =>
    props.follow.following() === id() || computer().update_status === "updating";
  const progressText = () => computerUpdateProgressText(computer().update_progress);
  const percent = () => {
    const reported = computer().update_progress?.progress_pct;
    return typeof reported === "number" && reported >= 0 && reported <= 100 ? reported : null;
  };

  // How the last update ended: this page's own follow first, else the failure
  // or rollback the Space still reports for the machine. A dismissed result
  // stays hidden until the machine reports a different one.
  const [dismissed, setDismissed] = createSignal<string | null>(null);
  const ended = createMemo<Ended | null>(() => {
    const own = props.follow.result();
    if (own !== null && own.computer === id()) {
      if (
        computer().update_status === "up_to_date" &&
        own.outcome !== "succeeded" &&
        own.outcome !== "handed_off"
      ) {
        return null;
      }
      const current = computerUpdateIdentityOf(computer());
      if (
        current.targetVersion !== null &&
        (current.targetVersion !== own.targetVersion || current.targetBuildId !== own.targetBuildId)
      ) {
        return null;
      }
      return { outcome: own.outcome, message: computerUpdateMessage(own.progress) };
    }
    const reported = computerUpdateOutcomeOf(computer());
    if (reported === "rolled_back" || reported === "failed" || reported === "handed_off") {
      return { outcome: reported, message: computerUpdateMessage(computer().update_progress) };
    }
    return null;
  });
  const endedKey = () => {
    const current = ended();
    return current === null ? null : `${current.outcome}:${current.message ?? ""}`;
  };
  const shownEnded = () => (endedKey() !== dismissed() ? ended() : null);
  const endedText = (current: Ended) =>
    current.message === null
      ? outcomeText(current.outcome)
      : `${outcomeText(current.outcome)} ${current.message}`;

  const starting = () => props.follow.starting() === id();
  // Why the Space refused to start the update, in its own short words, until
  // the reader closes it or another refusal replaces it.
  const [dismissedRefusal, setDismissedRefusal] = createSignal<string | null>(null);
  const refusalText = () => {
    const refusal = props.follow.startFailed();
    if (refusal === null || refusal.computer !== id()) return null;
    const detail = sanitizeComputerUpdateMessage(refusal.message);
    const text =
      detail === null
        ? t("computer.update.startFailed")
        : `${t("computer.update.startFailed")} ${detail}`;
    return text === dismissedRefusal() ? null : text;
  };

  // A machine the Space cannot update says why, once an update waits for it;
  // the command is offered only where the installed Neha has it.
  const manualReason = createMemo(() => {
    const capability = computer().update_capability;
    if (capability?.kind !== "manual_only") return null;
    const pending =
      computer().update_status === "update_available" ||
      computer().update_status === "update_required";
    return pending ? computerManualOnlyReason(capability.reason) : null;
  });
  const manualCommand = () => {
    if (manualReason() === null) return null;
    const capability = computer().update_capability;
    return capability?.kind === "manual_only"
      ? computerManualUpdateCommand(capability.reason)
      : null;
  };

  const applicable = () => canApplyComputerUpdate(computer(), props.accountId);
  // Nothing renders for a machine with nothing to say, so another reader's row
  // keeps its own state word alone.
  const visible = () =>
    shownEnded() !== null ||
    refusalText() !== null ||
    updating() ||
    manualReason() !== null ||
    applicable() ||
    beside.toArray().length > 0;

  return (
    <Show when={visible()}>
      <div class="computer-update-controls" data-computer={id()}>
        <Show when={shownEnded()}>
          {(current) => (
            <Banner
              class="computer-update-controls__result"
              tone={outcomeTone(current().outcome)}
              onDismiss={() => setDismissed(endedKey())}
            >
              {endedText(current())}
            </Banner>
          )}
        </Show>
        <Show when={refusalText()}>
          {(text) => (
            <Banner
              class="computer-update-controls__result"
              tone="error"
              onDismiss={() => setDismissedRefusal(text())}
            >
              {text()}
            </Banner>
          )}
        </Show>
        <Show when={updating()}>
          <p class="computer-update-controls__progress" role="status">
            <span>{progressText() ?? t("computer.update.reason.updating")}</span>
            <Show when={percent() !== null}>
              <Meter
                class="computer-update-controls__meter"
                value={percent() ?? 0}
                max={100}
                label={t("computer.update.status.updating")}
                valueText={progressText() ?? undefined}
              />
            </Show>
          </p>
        </Show>
        <Show when={manualReason()}>
          {(reason) => <p class="computer-update-controls__reason">{reason()}</p>}
        </Show>
        <Show when={manualCommand()}>
          {(command) => (
            <div class="computer-update-controls__manual">
              <p class="computer-update-controls__hint">
                {t("computer.update.manual.commandHint")}
              </p>
              <CopyableValue
                value={command()}
                copyLabel={t("computer.update.manual.copyLabel")}
                copiedLabel={t("settings.command.copied")}
                failedLabel={t("settings.command.copyFailed")}
              />
            </div>
          )}
        </Show>
        <Show when={applicable() || beside.toArray().length > 0}>
          <div class="computer-update-controls__actions">
            <Show when={applicable()}>
              <Button
                variant="soft"
                size="sm"
                class="computer-update-controls__apply"
                disabled={starting()}
                onClick={() => props.follow.apply(id())}
              >
                {starting() ? t("computer.update.starting") : t("computer.update.apply")}
              </Button>
            </Show>
            {beside()}
          </div>
        </Show>
      </div>
    </Show>
  );
}

// The owner's standing choice for how the Space updates the machine: ask
// first, or update it unasked when it is idle. The choice is shown while it is
// written, falls back to the confirmed record on refusal, and says so.
export function ComputerUpdatePolicyControl(props: {
  computer: () => Computer;
  accountId: string;
  follow: ComputerUpdateFollow;
  disabled?: boolean;
}) {
  const computer = props.computer;
  const editable = () => canEditComputerUpdatePolicy(computer(), props.accountId);
  const current = (): ComputerUpdatePolicy => {
    const draft = props.follow.policyDraft();
    return draft !== null && draft.computer === computer().id
      ? draft.policy
      : effectiveComputerUpdatePolicy(computer());
  };
  const saving = () => props.follow.policySaving() === computer().id;
  const failed = () => props.follow.policyFailed() === computer().id;

  return (
    <Show when={editable()}>
      <div class="computer-update-policy" data-computer={computer().id}>
        <SegmentedControl<ComputerUpdatePolicy>
          class="computer-update-policy__control"
          label={t("computer.update.policy.title")}
          value={current()}
          disabled={props.disabled === true || saving()}
          items={[
            { value: "ask", label: t("computer.update.policy.ask") },
            { value: "auto", label: t("computer.update.policy.auto") },
          ]}
          onChange={(policy) => void props.follow.choosePolicy(computer().id, policy)}
        />
        <p class="computer-update-policy__hint">
          {t(
            current() === "auto"
              ? "computer.update.policy.autoHint"
              : "computer.update.policy.askHint",
          )}
        </p>
        <Show when={failed()}>
          <Banner tone="error">{t("computer.update.policy.failed")}</Banner>
        </Show>
      </div>
    </Show>
  );
}
