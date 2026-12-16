import {
  createEffect,
  createSignal,
  createTrackedEffect,
  createUniqueId,
  For,
  Show,
} from "solid-js";
import { computerIsOwnMachine, computerLabel } from "@/pages/chat";
import type { BotPicture, Computer } from "@/shared/api";
import { t } from "@/shared/i18n";
import { isCurrentComputer } from "@/shared/lib/computerIdentity";
import BotAvatar, {
  type AvatarChangeMeta,
  type BotState as BotAvatarState,
  BotPictureEditor,
  botColour,
  loadPreferredEngine,
  randomPicture,
  savePreferredEngine,
} from "@/shared/ui/BotAvatar";
import DialogShell from "@/shared/ui/DialogShell";
import { Field, Input, Select, Textarea } from "@/shared/ui/Field";
import FolderField from "@/shared/ui/FolderField";

// Naming a Bot and choosing its picture in the standard dialog.
// The form opens on a fresh random picture from the user's preferred avatar
// engine and lets name edits derive an untouched coat colour; once the User
// picks a colour, subsequent name edits keep it. The form owns what it is
// doing: an empty name sends nothing, a refusal is the form's own to say, and
// a create that is on its way cannot be taken back.
//
// The wide viewport centres the dialog over the client. On a phone the same
// dialog rises from the bottom as a sheet: the fields scroll on their own, and
// Cancel and Create stay in reach under them.
export default function NewBotForm(props: {
  computers: Computer[];
  onCreate: (
    name: string,
    computer?: string,
    picture?: BotPicture,
    instructions?: string,
    description?: string,
    workingDir?: string,
  ) => Promise<string | null>;
  onCancel: () => void;
  onCreated: () => void;
}) {
  const [name, setName] = createSignal("");
  let nameInput: HTMLInputElement | undefined;
  const freshPicture = () => randomPicture(loadPreferredEngine(), { colour: "violet" });
  const [draftPicture, setDraftPicture] = createSignal<BotPicture>(freshPicture());
  const [colourTouched, setColourTouched] = createSignal(false);
  const [previewState, setPreviewState] = createSignal<BotAvatarState>("idle");
  // A new Bot works on the owner's Space Computer unless the User gives it one
  // they already hold: a paired Local Computer or their own SSH Computer.
  const [computer, setComputer] = createSignal("");
  const [workingDir, setWorkingDir] = createSignal("");
  const [instructions, setInstructions] = createSignal("");
  const [description, setDescription] = createSignal("");
  const [sending, setSending] = createSignal(false);
  const [refused, setRefused] = createSignal<string | null>(null);
  const [nameError, setNameError] = createSignal<string | null>(null);
  const nameErrorId = createUniqueId();
  const computerId = createUniqueId();
  const computerHintId = createUniqueId();
  const descriptionId = createUniqueId();
  const workingDirId = createUniqueId();

  // The dialog opens on the name field; DialogShell keeps the keyboard in the
  // surface and refuses Escape while a create is on its way.
  createTrackedEffect(() => {
    queueMicrotask(() => nameInput?.focus());
  });

  // Once a name is typed, an untouched coat colour follows the trimmed name
  // while keeping the current engine parameters (such as the d20 roll).
  const trimmedName = () => name().trim();
  const previewPicture = (): BotPicture => {
    const base = draftPicture();
    if (colourTouched() || trimmedName() === "" || !("colour" in base)) return base;
    return { ...base, colour: botColour(trimmedName()) };
  };
  // A new Bot's Home may be any Computer its owner operates: Local or SSH.
  // The Space's default Computer is already the empty choice above them, so
  // it is not listed a second time.
  const machines = () =>
    props.computers.filter(
      (known) => !known.space && computerIsOwnMachine(known) && isCurrentComputer(known),
    );
  const unavailable = () =>
    computer() !== "" && !machines().some((known) => known.id === computer() && known.online);
  const offlineHint = () =>
    machines().some((known) => !known.online) ? t("bots.new.computer.offline") : undefined;
  // The Computer a select choice names: the Space's own default Computer for
  // the empty choice, or the chosen one. Only a Local Computer has a working
  // folder; a Hosted or SSH Computer uses its own directory.
  function computerForChoice(choice: string): Computer | null {
    if (choice === "") return props.computers.find((known) => known.space) ?? null;
    return props.computers.find((known) => known.id === choice) ?? null;
  }
  const targetComputer = () => computerForChoice(computer());
  const localTarget = () => targetComputer()?.kind === "local";
  // A path belongs to the Computer it was picked for. Moving the form to
  // another target starts the folder field clean.
  let folderTarget: string | null | undefined;
  createEffect(
    () => targetComputer()?.id ?? null,
    (targetId) => {
      if (folderTarget !== undefined && folderTarget !== targetId) setWorkingDir("");
      folderTarget = targetId;
    },
  );
  const blank = () => name().trim() === "";

  function updatePicture(next: BotPicture, meta?: AvatarChangeMeta) {
    if (meta?.colourChanged) {
      setColourTouched(true);
    }
    setDraftPicture(next);
  }

  function cancel() {
    if (sending()) return;
    props.onCancel();
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (sending() || unavailable()) return;
    if (blank()) {
      setNameError(t("bots.new.nameRequired"));
      nameInput?.focus();
      return;
    }
    setNameError(null);
    const chosen = computer();
    const folder = workingDir().trim();
    const submittedPicture = previewPicture();
    setSending(true);
    setRefused(null);
    const said = await props.onCreate(
      name().trim(),
      chosen === "" ? undefined : chosen,
      submittedPicture,
      instructions().trim() === "" ? undefined : instructions().trim(),
      description().trim() === "" ? undefined : description().trim(),
      localTarget() && folder !== "" ? folder : undefined,
    );
    // A create the Space answered is done: the Bot is there, so the form closes
    // over a clean slate whatever the lists went on to say.
    setSending(false);
    if (said === null) {
      savePreferredEngine(submittedPicture.engine);
      setName("");
      setComputer("");
      setWorkingDir("");
      setInstructions("");
      setDescription("");
      setColourTouched(false);
      setPreviewState("idle");
      setDraftPicture(freshPicture());
      props.onCreated();
      return;
    }
    // A refusal keeps the name the User typed, and says what the Space said, so
    // the form is the one place to fix it.
    setRefused(said);
  }

  const refusedNote = () => (
    <Show when={refused()}>
      <p class="roster__form-error" role="alert">
        {refused()}
      </p>
    </Show>
  );

  const fields = () => (
    <>
      <div class="create-bot__identity">
        <div class="create-bot__preview">
          <BotAvatar
            name={name()}
            picture={previewPicture()}
            state={previewState()}
            size="xl"
            pose="front"
          />
        </div>
        <label class="field">
          <span class="field__label">{t("setup.bot.name")}</span>
          <input
            class="input"
            ref={nameInput}
            name="bot_name"
            type="text"
            value={name()}
            placeholder={t("bots.new.nameHint")}
            aria-invalid={nameError() === null ? "false" : "true"}
            aria-describedby={nameError() === null ? undefined : nameErrorId}
            onInput={(event) => {
              setNameError(null);
              setName(event.currentTarget.value);
            }}
          />
          <Show when={nameError()}>
            <p class="field__error" id={nameErrorId} role="alert">
              {nameError()}
            </p>
          </Show>
        </label>
      </div>
      <Field forId={descriptionId} label={t("bot.settings.description")}>
        <Input
          id={descriptionId}
          name="bot_description"
          type="text"
          maxlength={280}
          value={description()}
          placeholder={t("bot.settings.description.placeholder")}
          disabled={sending()}
          onInput={(event) => setDescription(event.currentTarget.value)}
        />
      </Field>
      <div class="field">
        <span class="field__label">{t("bots.new.instructions")}</span>
        <Textarea
          ariaLabel={t("bots.new.instructions")}
          name="bot_instructions"
          rows={4}
          value={instructions()}
          disabled={sending()}
          onInput={(event) => setInstructions(event.currentTarget.value)}
        />
      </div>
      <BotPictureEditor
        name={trimmedName()}
        picture={previewPicture()}
        disabled={sending()}
        previewState={previewState()}
        onPreviewState={setPreviewState}
        onChange={updatePicture}
      />
      <Show when={machines().length > 0 || unavailable()}>
        <Field
          forId={computerId}
          label={t("bots.new.computer")}
          hint={offlineHint()}
          hintId={offlineHint() ? computerHintId : undefined}
        >
          <Select
            id={computerId}
            name="bot_computer"
            disabled={sending()}
            value={computer()}
            ariaDescribedBy={offlineHint() ? computerHintId : undefined}
            onChange={(event) => setComputer(event.currentTarget.value)}
          >
            <option value="">{t("computer.space")}</option>
            <Show when={unavailable() && !machines().some((known) => known.id === computer())}>
              <option disabled value={computer()}>
                {t("settings.computers.status.notPaired")}
              </option>
            </Show>
            <For each={machines()}>
              {(known) => (
                <option value={known.id} disabled={!known.online}>
                  {computerLabel(known, props.computers)}
                </option>
              )}
            </For>
          </Select>
        </Field>
      </Show>
      <Show when={localTarget()}>
        <div class="field">
          <label class="field__label" for={workingDirId}>
            {t("bots.new.workingDir")}
          </label>
          <FolderField
            id={workingDirId}
            name="bot_working_dir"
            ariaLabel={t("bots.new.workingDir")}
            computerId={targetComputer()?.id ?? null}
            value={workingDir()}
            disabled={sending()}
            onInput={setWorkingDir}
          />
          <span class="field__hint">{t("bots.new.workingDir.hint")}</span>
        </div>
      </Show>
    </>
  );

  return (
    <DialogShell
      title={t("bots.new.title")}
      closeLabel={t("bots.new.close")}
      size="md"
      class="roster-create"
      footerClass="roster-create__foot"
      busy={sending()}
      onClose={cancel}
      onSubmit={(event) => void submit(event)}
      footer={{
        cancel: { label: t("common.cancel"), onClick: cancel, disabled: sending() },
        confirm: { label: t("setup.bot.create"), disabled: sending() || unavailable() },
      }}
    >
      {fields()}
      {refusedNote()}
    </DialogShell>
  );
}
