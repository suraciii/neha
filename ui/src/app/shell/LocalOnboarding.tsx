import { createEffect, createSignal, createUniqueId, Show, untrack } from "solid-js";
import type { Commands, Computer } from "@/shared/api";
import { localComputerId as readLocalComputerId, spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { invalidArgumentReason } from "@/shared/lib/errors";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import FolderField from "@/shared/ui/FolderField";

/** A shell failure sentence, trimmed, or null when it gave none. */
function failureMessage(value: unknown): string | null {
  return typeof value === "string" && value.trim() !== "" ? value.trim() : null;
}

// The Local Space's first-run step. It states plainly what allowing Bots on
// this computer means, and records the choice once: Allow writes the Allow
// execution policy (and an optional default working folder) before completing;
// Not now completes without changing the policy, so Ask once stays in force.
export default function LocalOnboarding(props: {
  accountId: string;
  computers: Computer[];
  commands: Commands;
  // Re-reads the Computers after the policy or folder writes land.
  onRefresh: () => Promise<void>;
  onCompleted: () => void;
}) {
  const [folder, setFolder] = createSignal("");
  const [saving, setSaving] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  // Whether the User has answered this step. Once they have, no external
  // Computers update may unmount the dialog: only `finish()` closes it after
  // the folder, policy, and completion writes all succeeded.
  const [acted, setActed] = createSignal(false);
  // The shell's terminal pairing state: a failed attempt says why and offers
  // a retry instead of leaving the waiting text on screen forever.
  const [pairingFailed, setPairingFailed] = createSignal<{ message: string | null } | null>(null);
  const [retrying, setRetrying] = createSignal(false);
  // Bumped by every shell event and User action, so an answer to an older
  // status read never overwrites a newer pairing state.
  let pairingStateVersion = 0;
  let confirmButton: HTMLButtonElement | undefined;
  const folderId = createUniqueId();

  // The Local Computer the desktop shell paired to this machine. The Space may
  // list several owned Local Computers; only the pairing table names this one,
  // and a stale `paired` flag says nothing about the physical machine.
  const [machineId, setMachineId] = createSignal<string | null | undefined>(undefined);

  createEffect(
    () =>
      [
        props.accountId,
        props.computers.map((known) => `${known.id}:${known.online}:${known.paired}`).join("|"),
      ] as const,
    () => {
      void readLocalComputerId()
        .then((id) => setMachineId(typeof id === "string" && id !== "" ? id : null))
        .catch(() => setMachineId(null));
    },
  );

  // This machine's Local Computer, once it has paired and is online. Missing
  // bridge identity, another machine, or a pairing still finishing leaves the
  // primary action disabled.
  const pairedComputer = () => {
    const id = machineId();
    if (typeof id !== "string") return null;
    return (
      props.computers.find(
        (known) => known.id === id && known.kind === "local" && known.owner === props.accountId,
      ) ?? null
    );
  };
  const readyComputer = () => {
    const computer = pairedComputer();
    return computer?.online === true ? computer : null;
  };

  function resolveComputerId(): string | null {
    return readyComputer()?.id ?? null;
  }

  function finish(): void {
    props.onCompleted();
  }

  // The shell starts this machine's Local Computer from this page's own
  // session and reports its terminal state. A failure names what happened and
  // stays retryable; a connection asks for the fresh Computer list.
  createEffect(
    () => spacePageBridge()?.onLocalComputerState,
    (subscribe) => {
      if (!subscribe) return;
      return subscribe((state) => {
        pairingStateVersion += 1;
        if (state.phase === "connected") {
          setPairingFailed(null);
          void props.onRefresh().catch(() => {
            // The choice is recorded; a failed refresh keeps what the page shows.
          });
        } else if (state.phase === "failed") {
          setPairingFailed({ message: failureMessage(state.message) });
        } else {
          setPairingFailed(null);
        }
      });
    },
  );

  // The shell keeps the last failure for a page that opens after an attempt
  // and can say whether this computer is online now. Read that once on mount
  // so a dialog that opened late shows a retained failure, or refreshes a
  // Computer whose list read predates the connection. A newer shell event or
  // User action bumps the version and wins over this snapshot.
  createEffect(
    () => spacePageBridge()?.localComputerStatus,
    (readStatus) => {
      if (!readStatus) return;
      let live = true;
      const version = pairingStateVersion;
      void readStatus()
        .then((status) => {
          if (!live || version !== pairingStateVersion) return;
          if (!status || typeof status !== "object") return;
          if (status.online) {
            setPairingFailed(null);
            if (untrack(readyComputer) === null) {
              void props.onRefresh().catch(() => {
                // A failed read leaves the waiting state in place.
              });
            }
            return;
          }
          const message = failureMessage(status.message);
          setPairingFailed(message === null ? null : { message });
        })
        .catch(() => {
          // An older shell or an unreadable status leaves the waiting state in place.
        });
      return () => {
        live = false;
      };
    },
  );

  async function retryPairing(): Promise<void> {
    if (retrying() || saving()) return;
    const version = ++pairingStateVersion;
    const bridge = spacePageBridge();
    setPairingFailed(null);
    setError(null);
    if (!bridge?.retryLocalComputer) {
      try {
        await props.onRefresh();
      } catch {
        // A failed read leaves the waiting state in place.
      }
      return;
    }
    setRetrying(true);
    try {
      const answer = await bridge.retryLocalComputer();
      // A newer shell event or User action owns the pairing state now.
      if (version !== pairingStateVersion) return;
      if (answer?.cancelled) return;
      if (answer?.ok !== true) {
        setPairingFailed({
          message: failureMessage(answer?.message),
        });
      }
    } catch (reason) {
      if (version === pairingStateVersion) {
        setPairingFailed({ message: invalidArgumentReason(reason) });
      }
    } finally {
      setRetrying(false);
    }
  }

  // Records completion only when the shell says it wrote the profile record.
  async function complete(): Promise<void> {
    const record = spacePageBridge()?.localOnboardingComplete;
    if (!record) throw new Error("the desktop shell cannot record this step");
    const answer = await record();
    if (answer?.ok !== true) throw new Error("the desktop shell did not record this step");
  }

  // An older desktop profile has no onboarding record yet. When this machine's
  // existing policy is already something other than Ask once, the step would
  // misdescribe it: record completion silently and never show the dialog. A
  // failed record keeps the step hidden for this session and retries next launch.
  const [suppressed, setSuppressed] = createSignal(false);
  let suppressedFor: string | null = null;
  createEffect(
    () => ({ answered: acted(), computer: pairedComputer() }),
    ({ answered, computer }) => {
      if (answered) return;
      if (computer === null) return;
      const policy = computer.execution_policy;
      if (policy === undefined || policy === "ask_first") return;
      if (suppressedFor === computer.id) return;
      suppressedFor = computer.id;
      setSuppressed(true);
      void complete().then(
        () => finish(),
        () => {
          // Hidden this session; the next launch retries.
        },
      );
    },
  );

  const policyAlreadyChosen = () => {
    const computer = pairedComputer();
    const policy = computer?.execution_policy;
    return policy !== undefined && policy !== "ask_first";
  };
  // Identity is unknown until the shell answers; hiding the dialog meanwhile
  // keeps an existing policy from flashing the first-run copy.
  const showDialog = () =>
    machineId() !== undefined && !suppressed() && (acted() || saving() || !policyAlreadyChosen());

  async function allow() {
    if (saving() || readyComputer() === null) return;
    pairingStateVersion += 1;
    setActed(true);
    setSaving(true);
    setError(null);
    try {
      const computerId = resolveComputerId();
      if (computerId === null) throw new Error("no Local Computer is ready");
      const chosen = folder().trim();
      if (chosen !== "") {
        // The folder is validated by the Space before the policy changes: an
        // invalid path fails without granting execution.
        await props.commands.command("computer_update", {
          computer: computerId,
          default_working_dir: chosen,
        });
      }
      await props.commands.command("computer_execution_policy_set", {
        computer: computerId,
        policy: "allow",
      });
      await complete();
      try {
        await props.onRefresh();
      } catch {
        // The choice is recorded; a failed refresh keeps what the page shows.
      }
      finish();
    } catch (reason) {
      setError(invalidArgumentReason(reason) ?? t("localOnboarding.error"));
    } finally {
      setSaving(false);
    }
  }

  async function notNow() {
    if (saving()) return;
    pairingStateVersion += 1;
    setActed(true);
    setSaving(true);
    setError(null);
    try {
      await complete();
      finish();
    } catch (reason) {
      setError(invalidArgumentReason(reason) ?? t("localOnboarding.error"));
    } finally {
      setSaving(false);
    }
  }

  return (
    <Show when={showDialog()}>
      <DialogShell
        title={t("localOnboarding.title")}
        closeLabel={t("localOnboarding.notNow")}
        size="md"
        class="local-onboarding"
        bodyClass="dialog__stack"
        inertSiblings
        busy={saving()}
        initialFocus={() => (readyComputer() !== null ? confirmButton : undefined)}
        confirmRef={(element) => {
          confirmButton = element;
        }}
        onClose={() => void notNow()}
        footer={{
          cancel: {
            label: t("localOnboarding.notNow"),
            onClick: () => void notNow(),
            disabled: saving(),
          },
          confirm: {
            label: t("localOnboarding.allow"),
            onClick: () => void allow(),
            disabled: saving() || readyComputer() === null,
          },
        }}
      >
        <p class="dialog__text">{t("localOnboarding.body")}</p>
        <Show when={readyComputer() === null ? pairingFailed() : null}>
          {(failed) => (
            <div class="field" data-local-onboarding-failed>
              <p class="field__error" role="alert">
                {t("localOnboarding.pairingFailed")}
              </p>
              <Show when={failed().message}>
                {(message) => <p class="field__hint">{message()}</p>}
              </Show>
              <Button
                variant="quiet"
                size="sm"
                disabled={saving() || retrying()}
                onClick={() => void retryPairing()}
              >
                {retrying() ? t("settings.computers.connect.working") : t("common.retry")}
              </Button>
            </div>
          )}
        </Show>
        <Show when={readyComputer() === null && pairingFailed() === null}>
          <p class="field__hint" role="status" data-local-onboarding-waiting>
            {t("localOnboarding.waiting")}
          </p>
        </Show>
        <div class="field">
          <label class="field__label" for={folderId}>
            {t("localOnboarding.folder")}
          </label>
          <FolderField
            id={folderId}
            name="local_onboarding_folder"
            ariaLabel={t("localOnboarding.folder")}
            computerId={machineId()}
            value={folder()}
            disabled={saving()}
            onInput={(value) => {
              setFolder(value);
              setError(null);
            }}
          />
          <span class="field__hint">{t("localOnboarding.folderHint")}</span>
        </div>
        <Show when={error()}>
          {(said) => (
            <p class="field__error" role="alert">
              {said()}
            </p>
          )}
        </Show>
      </DialogShell>
    </Show>
  );
}
