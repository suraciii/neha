import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { type MessageKey, t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import { Input } from "@/shared/ui/Field";
import IconButton from "@/shared/ui/IconButton";
import "./SpaceNameEditor.css";

// The Space's name with the Owner's inline rename on the same line. The draft
// lives in the dialog's section state so a phone's Back keeps what the Owner
// typed while the pane is unmounted.
export default function SpaceNameEditor(props: {
  spaceName: string;
  draft: string | null;
  onDraft: (value: string | null) => void;
  canRename: boolean;
  busy: boolean;
  /** The line under the name, such as the membership summary on Members. */
  meta?: JSX.Element;
  onRename?: (name: string) => Promise<boolean>;
  onNote?: (key: MessageKey | null) => void;
}) {
  let edit: HTMLButtonElement | undefined;
  let input: HTMLInputElement | undefined;
  const changed = () => {
    const trimmed = props.draft?.trim() ?? "";
    return trimmed !== "" && trimmed !== props.spaceName.trim();
  };
  const finishRename = () => {
    props.onDraft(null);
    queueMicrotask(() => edit?.focus());
  };
  async function saveSpaceName(event: SubmitEvent) {
    event.preventDefault();
    const name = props.draft?.trim();
    if (!name || props.busy || !props.canRename || !changed()) return;
    props.onNote?.(null);
    if (await props.onRename?.(name)) {
      finishRename();
      props.onNote?.("settings.general.spaceName.saved");
    }
  }

  return (
    <Show
      when={props.canRename && props.draft !== null}
      fallback={
        <div class="settings-members__name-row">
          <div class="row__text">
            <span class="row__meta">{t("settings.general.spaceName")}</span>
            <span class="row__name">{props.spaceName}</span>
            <Show when={props.meta}>
              <span class="row__meta">{props.meta}</span>
            </Show>
          </div>
          <Show when={props.canRename}>
            <IconButton
              icon="edit"
              size="sm"
              label={t("settings.models.edit")}
              ref={(element) => {
                edit = element;
              }}
              disabled={props.busy}
              onClick={() => {
                props.onDraft(props.spaceName);
                queueMicrotask(() => input?.select());
              }}
            />
          </Show>
        </div>
      }
    >
      <form class="settings-members__name-row" onSubmit={(event) => void saveSpaceName(event)}>
        <Input
          ref={(element) => {
            input = element;
          }}
          ariaLabel={t("settings.general.spaceName")}
          name="space_name"
          maxlength={64}
          value={props.draft ?? ""}
          disabled={props.busy}
          onInput={(event) => props.onDraft(event.currentTarget.value)}
        />
        <Button variant="quiet" disabled={props.busy} onClick={finishRename}>
          {t("common.cancel")}
        </Button>
        <Button variant="primary" type="submit" disabled={props.busy || !changed()}>
          {props.busy ? t("common.working") : t("common.save")}
        </Button>
      </form>
    </Show>
  );
}
