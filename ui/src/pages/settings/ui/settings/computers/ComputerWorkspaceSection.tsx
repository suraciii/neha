// A Local Computer's working directory: the confirmed path, the owner's edit
// form, and the shell action that opens that folder on this machine. It sits
// inside the page's one Advanced fold, so a reader who never changes the folder
// never meets a path on the first screen.
import { createEffect, Show } from "solid-js";
import type { Computer } from "@/shared/api";
import { openLocalWorkspaceOnThisComputer } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { missingCapabilityExplanation } from "@/shared/lib/computers";
import { invalidArgumentReason, type WriteOutcome } from "@/shared/lib/errors";
import Button from "@/shared/ui/Button";
import FolderField from "../../FolderField";
import type { ComputersSectionProps, WorkspaceDetailState } from "./types";

interface ComputerWorkspaceSectionProps {
  computer: Computer;
  busy: boolean;
  accountId: string;
  computers: Computer[];
  canOpenWorkspace: boolean;
  selectedId: () => string | null;
  workspace: WorkspaceDetailState;
  onSetWorkspace: (computer: Computer, workspace: string) => Promise<WriteOutcome>;
  onNote: ComputersSectionProps["onNote"];
}

export default function ComputerWorkspaceSection(props: ComputerWorkspaceSectionProps) {
  const {
    workspaceDraft,
    setWorkspaceDraft,
    workspaceError,
    setWorkspaceError,
    workspaceSaving,
    setWorkspaceSaving,
    workspaceOpening,
    setWorkspaceOpening,
    workspaceOpenError,
    setWorkspaceOpenError,
  } = props.workspace;
  // Read the parent's Computer through an accessor so the detail follows a
  // refreshed record instead of pinning the first object it was rendered with.
  const computer = () => props.computer;
  // Only the owner of a Local Computer changes its working directory. Another
  // User reads no path and no control for a machine they do not own.
  const ownsComputer = (computer: Computer) => computer.owner === props.accountId;
  const missingWorkspace = () =>
    (computer().missing_capabilities ?? []).includes("workspace_management");
  const editingWorkspace = (computer: Computer) => {
    const draft = workspaceDraft();
    return draft !== null && draft.computer === computer.id;
  };
  // The path the edit form holds, or the path the Space confirmed.
  function workspaceDraftOf(computer: Computer): string {
    const draft = workspaceDraft();
    if (draft !== null && draft.computer === computer.id) return draft.value;
    return computer.workspace;
  }

  function patchWorkspaceDraft(computer: Computer, value: string) {
    setWorkspaceDraft({ computer: computer.id, value });
    setWorkspaceError(null);
  }

  function beginWorkspaceEdit(computer: Computer) {
    if (missingWorkspace() || computer.online !== true || props.busy) return;
    setWorkspaceDraft({ computer: computer.id, value: computer.workspace });
    setWorkspaceError(null);
    setWorkspaceOpenError(null);
  }

  function cancelWorkspaceEdit() {
    setWorkspaceDraft(null);
    setWorkspaceError(null);
  }

  async function saveWorkspace(computer: Computer): Promise<void> {
    if (props.busy || workspaceSaving() || missingWorkspace() || computer.online !== true) return;
    // Capture the path the User saw before the write, so a list update or an
    // in-place Computer object cannot turn the old directory into the new one.
    const previous = computer.workspace;
    const next = workspaceDraftOf(computer).trim();
    if (next === "" || next === previous) return;
    setWorkspaceSaving(true);
    setWorkspaceError(null);
    props.onNote(null);
    let outcome: WriteOutcome;
    try {
      outcome = await props.onSetWorkspace(computer, next);
    } catch (reason) {
      outcome = { ok: false, error: reason };
    } finally {
      // Clear the detail-owned saving flag even if the Advanced fold collapsed
      // while the write was in flight, so reopening Advanced is never wedged.
      setWorkspaceSaving(false);
    }
    if (props.selectedId() !== computer.id) return;
    if (!outcome.ok) {
      setWorkspaceError(
        invalidArgumentReason(outcome.error) ?? t("settings.computers.workspace.error"),
      );
      return;
    }
    setWorkspaceDraft(null);
    // The Space answers the canonical directory; prefer it over the typed text
    // when the refreshed list already carries it.
    const updated = props.computers.find((known) => known.id === computer.id);
    const saved =
      updated !== undefined && updated.workspace !== previous ? updated.workspace : next;
    props.onNote(
      previous === ""
        ? { key: "settings.computers.workspace.savedFresh", params: { next: saved } }
        : { key: "settings.computers.workspace.saved", params: { next: saved, previous } },
    );
  }

  // The shell reads the saved Workspace and opens it in the file manager. A
  // refusal stays on the row as a quiet sentence rather than a banner.
  async function openWorkspace(): Promise<void> {
    if (props.busy || workspaceOpening()) return;
    const viewing = computer().id;
    setWorkspaceOpenError(null);
    setWorkspaceOpening(true);
    const result = await openLocalWorkspaceOnThisComputer();
    setWorkspaceOpening(false);
    if (result.ok || props.selectedId() !== viewing) return;
    // The shell's own sentence names the real cause, such as an unplugged
    // drive; only a refusal without one falls back to the generic hint.
    const reason = result.error?.trim() ?? "";
    setWorkspaceOpenError(reason !== "" ? reason : t("settings.computers.workspace.openFailed"));
  }

  // Moving into the edit form puts the keyboard on the field, so a keyboard
  // reader lands where the folder can be typed instead of hunting for it.
  let root: HTMLDivElement | undefined;
  createEffect(
    () => editingWorkspace(computer()),
    (editing) => {
      if (!editing) return;
      queueMicrotask(() => {
        const field = root?.querySelector<HTMLInputElement>('input[name="computer_workspace"]');
        if (field?.isConnected) field.focus();
      });
    },
  );

  return (
    <Show when={computer().kind === "local" && ownsComputer(computer())}>
      <div
        class="computer-working-dir computer-advanced__row"
        ref={(element) => {
          root = element;
        }}
      >
        <Show
          when={editingWorkspace(computer())}
          fallback={
            <div class="computer-advanced__line computer-working-dir__read">
              <span class="computer-working-dir__text">
                <span class="computer-advanced__label">
                  {t("settings.computers.workspace.title")}
                </span>
                <span
                  class="mono computer-working-dir__path"
                  title={computer().workspace === "" ? undefined : computer().workspace}
                >
                  {computer().workspace.trim() === "" ? "—" : computer().workspace}
                </span>
              </span>
              <span class="computer-working-dir__actions">
                <Show when={props.canOpenWorkspace}>
                  <Button
                    variant="quiet"
                    size="sm"
                    disabled={props.busy || workspaceOpening()}
                    onClick={() => void openWorkspace()}
                  >
                    {t("settings.computers.workspace.open")}
                  </Button>
                </Show>
                <Show when={!missingWorkspace()}>
                  <Button
                    variant="quiet"
                    size="sm"
                    disabled={props.busy || computer().online !== true}
                    onClick={() => beginWorkspaceEdit(computer())}
                  >
                    {t("settings.computers.workspace.change")}
                  </Button>
                </Show>
              </span>
            </div>
          }
        >
          <form
            class="computer-working-dir__edit"
            onSubmit={(event) => {
              event.preventDefault();
              void saveWorkspace(computer());
            }}
          >
            <label class="computer-advanced__label" for={`computer-workspace-${computer().id}`}>
              {t("settings.computers.workspace.title")}
            </label>
            <FolderField
              id={`computer-workspace-${computer().id}`}
              name="computer_workspace"
              ariaLabel={t("settings.computers.workspace.title")}
              computerId={computer().id}
              value={workspaceDraftOf(computer())}
              disabled={props.busy || workspaceSaving()}
              onInput={(value) => patchWorkspaceDraft(computer(), value)}
            />
            <p class="computer-working-dir__hint">{t("settings.computers.workspace.changeHint")}</p>
            <div class="field-row">
              <Button
                variant="quiet"
                disabled={props.busy || workspaceSaving()}
                onClick={cancelWorkspaceEdit}
              >
                {t("common.cancel")}
              </Button>
              <Button
                type="submit"
                disabled={
                  props.busy ||
                  workspaceSaving() ||
                  missingWorkspace() ||
                  computer().online !== true ||
                  workspaceDraftOf(computer()).trim() === "" ||
                  workspaceDraftOf(computer()).trim() === computer().workspace
                }
              >
                {t("common.save")}
              </Button>
            </div>
          </form>
        </Show>
        <Show when={computer().online !== true && !missingWorkspace()}>
          <p class="computer-working-dir__offline" role="status">
            {t("settings.computers.workspace.offline")}
          </p>
        </Show>
        <Show when={missingWorkspace()}>
          <p class="computer-working-dir__offline" role="status">
            {missingCapabilityExplanation("workspace_management")}
          </p>
        </Show>
        <Show when={workspaceOpenError()}>
          {(message) => (
            <p class="computer-working-dir__open-error" role="status">
              {message()}
            </p>
          )}
        </Show>
        <Show when={workspaceError()}>
          {(message) => (
            <p class="field__error" role="alert">
              {message()}
            </p>
          )}
        </Show>
      </div>
    </Show>
  );
}
