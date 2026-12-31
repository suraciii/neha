import { createSignal, onSettled, Show, untrack } from "solid-js";
import type { Commands, Group } from "@/shared/api";
import { t } from "@/shared/i18n";
import DialogShell from "@/shared/ui/DialogShell";
import { Field, Input } from "@/shared/ui/Field";
import { ContainerAutomations } from "@/widgets/container-automations";

interface GroupSettingsSheetProps {
  group: Group;
  commands?: Commands;
  // Opens the Space Automations view when the Group has Automations attached.
  onOpenAutomations?: () => void;
  // Saves the name and the description; an empty description clears it. A
  // refusal comes back in the reader's words and keeps the sheet open.
  onSave: (name: string, description: string) => Promise<string | null>;
  onSaved: () => void;
  onClose: () => void;
}

// One Group's settings: its name and the one-line description peers read
// before they open it. A Group without a description keeps no empty line.
export default function GroupSettingsSheet(props: GroupSettingsSheetProps) {
  // The sheet starts from the Group it was opened with: it owns the fields
  // from there, so a later read never takes what the User typed.
  const [name, setName] = createSignal(untrack(() => props.group.name));
  const [description, setDescription] = createSignal(untrack(() => props.group.description ?? ""));
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  let nameInput: HTMLInputElement | undefined;

  onSettled(() => nameInput?.focus());

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy() || name().trim() === "") return;
    setBusy(true);
    setError(null);
    const refused = await props.onSave(name().trim(), description().trim());
    setBusy(false);
    if (refused === null) props.onSaved();
    else setError(refused);
  }

  return (
    <DialogShell
      title={t("group.settings.title")}
      closeLabel={t("group.settings.close")}
      size="sm"
      class="group-settings"
      bodyClass="dialog__stack"
      busy={busy()}
      onClose={props.onClose}
      onSubmit={(event) => void submit(event)}
      footer={{
        cancel: { label: t("common.cancel"), onClick: props.onClose, disabled: busy() },
        confirm: {
          label: busy() ? t("group.settings.saving") : t("group.settings.save"),
          disabled: busy() || name().trim() === "",
        },
      }}
    >
      <Field label={t("group.new.name")}>
        <Input
          ref={(element) => {
            nameInput = element;
          }}
          name="group_name"
          type="text"
          maxlength={80}
          autocomplete="off"
          value={name()}
          disabled={busy()}
          ariaInvalid={name().trim() === ""}
          onInput={(event) => setName(event.currentTarget.value)}
        />
      </Field>
      <Field label={t("group.settings.description")}>
        <Input
          name="group_description"
          type="text"
          maxlength={280}
          autocomplete="off"
          value={description()}
          placeholder={t("group.settings.descriptionPlaceholder")}
          disabled={busy()}
          onInput={(event) => setDescription(event.currentTarget.value)}
        />
      </Field>
      <Show when={error()}>
        {(said) => (
          <p class="field__error" role="alert">
            {said()}
          </p>
        )}
      </Show>
      <Show when={props.onOpenAutomations}>
        {(openAutomations) => (
          <ContainerAutomations
            containerId={props.group.id}
            commands={props.commands}
            onManage={openAutomations()}
          />
        )}
      </Show>
    </DialogShell>
  );
}
