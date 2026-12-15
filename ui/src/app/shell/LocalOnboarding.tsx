import { createEffect, createSignal, createUniqueId, Show } from "solid-js";
import type { Commands, Computer } from "@/shared/api";
import { localComputerId as readLocalComputerId, spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import DialogShell from "@/shared/ui/DialogShell";
import FolderField from "@/shared/ui/FolderField";

// The Local Space's first-run step. It states plainly what allowing Bots on
// this computer means, and records the choice once: Allow writes the Allow
// execution policy (and an optional default project folder) before completing;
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
  let userActed = false;
  createEffect(
    () => pairedComputer(),
    (computer) => {
      if (userActed) return;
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
  const showDialog = () => machineId() !== undefined && !suppressed() && !policyAlreadyChosen();

  async function allow() {
    if (saving() || readyComputer() === null) return;
    userActed = true;
    setSaving(true);
    setError(null);
    try {
      const computerId = resolveComputerId();
      if (computerId === null) throw new Error("no Local Computer is ready");
      await props.commands.command("computer_execution_policy_set", {
        computer: computerId,
        policy: "allow",
      });
      const chosen = folder().trim();
      if (chosen !== "") {
        await props.commands.command("computer_update", {
          computer: computerId,
          default_working_dir: chosen,
        });
      }
      await complete();
      try {
        await props.onRefresh();
      } catch {
        // The choice is recorded; a failed refresh keeps what the page shows.
      }
      finish();
    } catch {
      setError(t("localOnboarding.error"));
    } finally {
      setSaving(false);
    }
  }

  async function notNow() {
    if (saving()) return;
    userActed = true;
    setSaving(true);
    setError(null);
    try {
      await complete();
      finish();
    } catch {
      setError(t("localOnboarding.error"));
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
        <Show when={readyComputer() === null}>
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
