import { createSignal, createUniqueId, Show } from "solid-js";
import type { Commands, Computer } from "@/shared/api";
import { localComputerId as readLocalComputerId, spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { isCurrentComputer } from "@/shared/lib/computerIdentity";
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

  // The account's Local Computer, once this machine has paired and is online.
  // A pairing still finishing leaves the primary action disabled.
  const readyComputer = () =>
    props.computers.find(
      (known) =>
        known.kind === "local" &&
        known.owner === props.accountId &&
        known.online &&
        isCurrentComputer(known),
    ) ?? null;

  async function resolveComputerId(): Promise<string | null> {
    const known = readyComputer();
    if (known !== null) return known.id;
    const fallback = await readLocalComputerId();
    if (typeof fallback !== "string" || fallback === "") return null;
    const match = props.computers.find(
      (computer) =>
        computer.id === fallback &&
        computer.kind === "local" &&
        computer.online &&
        isCurrentComputer(computer),
    );
    return match?.id ?? null;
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

  async function allow() {
    if (saving() || readyComputer() === null) return;
    setSaving(true);
    setError(null);
    try {
      const computerId = await resolveComputerId();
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
  );
}
