import {
  createSignal,
  createUniqueId,
  For,
  Loading,
  Match,
  onSettled,
  Show,
  Switch,
} from "solid-js";
import {
  BotAvatar,
  botColour,
  loadPreferredEngine,
  NewBotPictureDialog,
  type NewBotPictureDraft,
  randomPicture,
  savePreferredEngine,
} from "@/entities/bot";
import { computerLabel, newBotComputerAvailable, newBotComputers } from "@/pages/chat";
import type { BotPicture, Commands, Computer } from "@/shared/api";
import { t } from "@/shared/i18n";
import { closeShortcutLayer, createNarrowViewport } from "@/shared/lib/interaction";
import { createHistoryDialog } from "@/shared/lib/navigation";
import { sameJson } from "@/shared/lib/primitives";
import Button from "@/shared/ui/Button";
import ConfirmDialog from "@/shared/ui/ConfirmDialog";
import DialogShell from "@/shared/ui/DialogShell";
import FaultBoundary from "@/shared/ui/FaultBoundary";
import { Field, Input, Textarea } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import { MenuItem, MenuPanel, MenuSeparator } from "@/shared/ui/Menu";
import NewBotTemplateForm from "./NewBotTemplateForm";
import "./NewBotForm.css";

// Naming a Bot and its optional details in the standard dialog. The form opens
// on a fresh random picture from the User's preferred avatar engine and lets a
// name edit derive an untouched coat colour; once the User picks a colour, a
// later name edit keeps it. A blank Bot and a Bot from a template share this
// parent: the picture editor and the template review each own a dialog shell of
// their own, and exactly one of the three is open at a time, so a subpage never
// stacks over the form it replaces.
//
// What the parent keeps while a subpage is open is the whole draft: the name
// (which the picture dialog previews), the optional description and
// instructions, the chosen Computer, and the picture plus its per-engine draft.
// Only the main dialog submits; a refusal keeps every field and says what the
// Space said, and a successful create is the App's to land in the new Chat.
export default function NewBotForm(props: {
  computers: Computer[];
  // The command transport the template subpage reads; without it the form still
  // creates blank Bots but cannot check a template file.
  commands?: Commands;
  // The Personal Model a new Bot binds to when the Space has no default Model,
  // named so the binding is never silent. Absent when the Space has a default.
  defaultPersonalModelLabel?: string;
  // Open from the New Bot keyboard shortcut: focus the name even on a phone,
  // where a pointer-opened sheet starts without raising the keyboard.
  fromShortcut?: boolean;
  onCreate: (
    name: string,
    computer?: string,
    picture?: BotPicture,
    instructions?: string,
    description?: string,
  ) => Promise<string | null>;
  // Creates a Bot from an uploaded `.neha-bot` digest and opens its Chat. The
  // Space validates and scans the file again; a refusal is the subpage's to show.
  onCreateFromTemplate?: (
    file: string,
    name: string,
    computer?: string,
    plugins?: string[],
  ) => Promise<string | null>;
  onTemplatePreview?: (preview: import("@/pages/chat").BotTemplatePreviewResult) => void;
  // Closes the form without returning focus to the New Bot button and opens
  // Settings → Computers in its Add flow.
  onOpenComputers?: () => void;
  onCancel: () => void;
  onCreated: () => void;
}) {
  const narrow = createNarrowViewport();
  const [route, setRoute] = createSignal<"form" | "picture" | "template">("form");
  const [returnFocus, setReturnFocus] = createSignal<"picture" | "template" | null>(null);
  const [name, setName] = createSignal("");
  const trimmedName = () => name().trim();
  const [description, setDescription] = createSignal("");
  const [instructions, setInstructions] = createSignal("");
  const [instructionsOpen, setInstructionsOpen] = createSignal(false);
  // A new Bot works on the owner's Space Computer unless the User gives it one
  // they already hold: a paired Local Computer or their own SSH Computer.
  const [computer, setComputer] = createSignal("");
  const [computerMenuOpen, setComputerMenuOpen] = createSignal(false);
  const [draftPicture, setDraftPicture] = createSignal<BotPicture>(
    randomPicture(loadPreferredEngine(), { colour: "violet" }),
  );
  const [pictureDraft, setPictureDraft] = createSignal<NewBotPictureDraft>();
  // A colour the User picked in the picture dialog stays through later name
  // edits; an untouched colour follows the name again.
  const [colourTouched, setColourTouched] = createSignal(false);
  const [pictureTouched, setPictureTouched] = createSignal(false);
  const [sending, setSending] = createSignal(false);
  const [refused, setRefused] = createSignal<string | null>(null);
  const [nameError, setNameError] = createSignal<string | null>(null);
  const [discardOpen, setDiscardOpen] = createSignal(false);
  const [pendingOpenComputers, setPendingOpenComputers] = createSignal(false);
  let nameInput: HTMLInputElement | undefined;
  let instructionsInput: HTMLTextAreaElement | undefined;
  let instructionsButton: HTMLButtonElement | undefined;
  let pictureButton: HTMLButtonElement | undefined;
  let templateButton: HTMLButtonElement | undefined;
  let computerTrigger: HTMLButtonElement | undefined;
  const nameErrorId = createUniqueId();
  const descriptionId = createUniqueId();
  const instructionsId = createUniqueId();
  const computerHintId = createUniqueId();
  const formId = createUniqueId();

  // One phone history step covers the whole draft. Inner surfaces consume Back
  // before the form offers to discard the draft, and a send in flight stays put.
  const dialog = createHistoryDialog({
    isMobile: narrow,
    key: "NewBotForm",
    onBack: () => {
      if (computerMenuOpen()) {
        setComputerMenuOpen(false);
        return true;
      }
      if (sending()) return true;
      if (discardOpen()) {
        setPendingOpenComputers(false);
        setDiscardOpen(false);
        return true;
      }
      // A subpage owns its own steps: Back inside the template review returns
      // to its source page before it returns to this form. Its DialogShell
      // closes one layer the way Escape does; the form keeps the history step.
      if (route() !== "form") {
        if (!closeShortcutLayer()) leaveSubpage();
        return true;
      }
      return !canClose();
    },
    onClose: () => props.onCancel(),
  });
  onSettled(() => dialog.show());

  const machines = () => newBotComputers(props.computers);
  const unavailable = () => !newBotComputerAvailable(machines(), computer());
  const selectedMachine = () => machines().find((known) => known.id === computer());
  // An offline or no longer paired Computer stays visible with the reason, so a
  // selected machine that cannot take the Bot is never a silent refusal.
  const computerHint = () => {
    if (computer() !== "" && selectedMachine() === undefined) {
      return t("bots.new.computer.notPaired");
    }
    return machines().some((known) => !known.online) ? t("bots.new.computer.offline") : undefined;
  };
  const computerRowVisible = () => machines().length > 0 || unavailable();
  const selectedComputerLabel = () => {
    const chosen = selectedMachine();
    if (chosen !== undefined) return computerLabel(chosen, props.computers);
    return computer() === "" ? t("computer.space") : t("settings.computers.status.notPaired");
  };

  // Once a name is typed, an untouched coat colour follows the trimmed name
  // while keeping the current engine parameters (such as the d20 roll).
  const previewPicture = (): BotPicture => {
    const base = draftPicture();
    if (colourTouched() || trimmedName() === "" || !("colour" in base)) return base;
    return { ...base, colour: botColour(trimmedName()) };
  };

  const dirty = () =>
    trimmedName() !== "" ||
    description().trim() !== "" ||
    instructions().trim() !== "" ||
    computer() !== "" ||
    pictureTouched();

  const instructionsSummary = () => {
    if (instructionsOpen()) return t("bots.new.collapse");
    const typed = instructions().trim();
    return typed === "" ? t("bots.new.optional") : typed;
  };

  // The form opens on the name when the User opened it with a keyboard (or on
  // a wide screen); a phone opened by a pointer starts on the dialog itself so
  // the keyboard does not cover the sheet before the User asks for it.
  function initialFocus(): HTMLElement | undefined {
    const target = returnFocus();
    setReturnFocus(null);
    if (target === "picture") return pictureButton;
    if (target === "template") return templateButton;
    if (props.fromShortcut === true || !narrow()) return nameInput;
    return undefined;
  }

  function leaveSubpage(): void {
    setReturnFocus(route() === "picture" ? "picture" : "template");
    setRoute("form");
  }

  function openPicture(): void {
    if (sending()) return;
    setRoute("picture");
  }

  function finishPicture(
    picture: BotPicture,
    draft: NewBotPictureDraft,
    colourChanged: boolean,
  ): void {
    if (colourChanged || !sameJson(picture, previewPicture())) setPictureTouched(true);
    setDraftPicture(picture);
    setPictureDraft(draft);
    setColourTouched(colourChanged);
    leaveSubpage();
  }

  function openTemplate(): void {
    if (sending()) return;
    setRoute("template");
  }

  function toggleInstructions(): void {
    const next = !instructionsOpen();
    setInstructionsOpen(next);
    queueMicrotask(() => {
      if (next) instructionsInput?.focus();
      else instructionsButton?.focus();
    });
  }

  function chooseComputer(id: string): void {
    setComputer(id);
    setComputerMenuOpen(false);
  }

  function leaveForComputers(): void {
    setPendingOpenComputers(false);
    dialog.dismiss();
    props.onOpenComputers?.();
  }

  function openAddComputer(): void {
    setComputerMenuOpen(false);
    if (sending() || discardOpen()) return;
    if (!dirty()) {
      leaveForComputers();
      return;
    }
    setPendingOpenComputers(true);
    setDiscardOpen(true);
  }

  function canClose(): boolean {
    if (sending() || discardOpen()) return false;
    if (!dirty()) return true;
    setPendingOpenComputers(false);
    setDiscardOpen(true);
    return false;
  }

  function closeForm(): void {
    if (dialog.open()) dialog.close();
    else props.onCancel();
  }

  async function submit(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (sending()) return;
    if (unavailable()) return;
    if (trimmedName() === "") {
      setNameError(t("bots.new.nameRequired"));
      nameInput?.focus();
      return;
    }
    setNameError(null);
    setRefused(null);
    setSending(true);
    const submittedPicture = previewPicture();
    const said = await props.onCreate(
      trimmedName(),
      computer() === "" ? undefined : computer(),
      submittedPicture,
      instructions().trim() === "" ? undefined : instructions().trim(),
      description().trim() === "" ? undefined : description().trim(),
    );
    // A successful create unmounts this draft. Only then remember the style
    // for next time; canceling or retrying never changes the preference.
    setSending(false);
    if (said === null) {
      savePreferredEngine(submittedPicture.engine);
      props.onCreated();
      return;
    }
    // A refusal keeps every field the User filled in, and says what the Space
    // said, so this form is the one place to fix it.
    setRefused(said);
  }

  const computerRow = () => (
    <div class="create-bot__computer">
      <button
        ref={(element) => {
          computerTrigger = element;
        }}
        type="button"
        class="create-bot__line"
        name="bot_computer"
        value={computer()}
        aria-haspopup="menu"
        aria-expanded={computerMenuOpen() ? "true" : "false"}
        aria-describedby={computerHint() ? computerHintId : undefined}
        disabled={sending()}
        onClick={() => setComputerMenuOpen(!computerMenuOpen())}
      >
        <Icon name="monitor" size="sm" />
        <span class="create-bot__line-label">{t("bots.new.computer")}</span>
        <span class="create-bot__line-end">
          <span class="create-bot__line-summary">{selectedComputerLabel()}</span>
          <Icon name="chevron-down" size="sm" class="create-bot__chevron" />
        </span>
      </button>
      <MenuPanel
        anchor={computerTrigger}
        open={computerMenuOpen()}
        label={t("bots.new.computer")}
        onClose={() => setComputerMenuOpen(false)}
        align="end"
        minWidth={240}
        class="create-bot__computer-menu"
      >
        <MenuItem
          label={t("computer.space")}
          checked={computer() === ""}
          onSelect={() => chooseComputer("")}
        />
        <For each={machines()}>
          {(known) => (
            <MenuItem
              label={computerLabel(known, props.computers)}
              checked={computer() === known.id}
              disabled={!known.online}
              onSelect={() => chooseComputer(known.id)}
            />
          )}
        </For>
        <Show when={computer() !== "" && machines().every((known) => known.id !== computer())}>
          <MenuItem
            label={t("settings.computers.status.notPaired")}
            checked
            disabled
            onSelect={() => {}}
          />
        </Show>
        <Show when={props.onOpenComputers && machines().length > 0}>
          <MenuSeparator />
          <MenuItem
            icon="plus"
            label={t("bots.new.computer.addAnother")}
            onSelect={openAddComputer}
          />
        </Show>
      </MenuPanel>
      <Show when={computerHint()}>
        {(hint) => (
          <p class="field__hint create-bot__hint" id={computerHintId}>
            {hint()}
          </p>
        )}
      </Show>
    </div>
  );

  const form = () => (
    <DialogShell
      title={t("bots.new")}
      closeLabel={t("bots.new.close")}
      size="md"
      class="roster-create"
      busy={sending()}
      initialFocus={initialFocus}
      onClose={() => {
        if (canClose()) closeForm();
      }}
      onEscape={canClose}
      customFooter={
        <footer class="dialog__foot roster-create__foot">
          <Button
            ref={(element) => {
              templateButton = element;
            }}
            variant="ghost"
            size="lg"
            icon="layers"
            class="create-bot__template-entry"
            disabled={sending()}
            onClick={openTemplate}
          >
            {t("bots.new.fromTemplate")}
          </Button>
          <Button
            variant="primary"
            size="lg"
            type="submit"
            form={formId}
            disabled={sending() || unavailable()}
          >
            {t("setup.bot.create")}
          </Button>
        </footer>
      }
    >
      <form
        id={formId}
        class="create-bot__form"
        onSubmit={(event) => void submit(event)}
        novalidate
      >
        <div class="create-bot__identity">
          <button
            ref={(element) => {
              pictureButton = element;
            }}
            type="button"
            class="create-bot__picture"
            data-newbot-picture
            aria-label={t("bot.picture.title")}
            disabled={sending()}
            onClick={openPicture}
          >
            <span class="create-bot__preview">
              <BotAvatar
                name={trimmedName()}
                picture={previewPicture()}
                state="idle"
                size="xl"
                pose="front"
              />
            </span>
            <span class="create-bot__edit" aria-hidden="true">
              <Icon name="edit" size="sm" />
            </span>
          </button>
          <Field label={t("setup.bot.name")} error={nameError() ?? undefined} errorId={nameErrorId}>
            <Input
              ref={(element) => {
                nameInput = element;
              }}
              name="bot_name"
              type="text"
              autocomplete="off"
              value={name()}
              placeholder={t("bots.new.namePlaceholder")}
              disabled={sending()}
              onInput={(event) => {
                setNameError(null);
                setName(event.currentTarget.value);
              }}
            />
          </Field>
        </div>
        <div class="create-bot__field create-bot__description">
          <label class="create-bot__label" for={descriptionId}>
            <span>{t("bots.new.description.label")}</span>
            <span class="create-bot__optional">{t("bots.new.optional")}</span>
          </label>
          <Input
            id={descriptionId}
            name="bot_description"
            type="text"
            maxlength={280}
            value={description()}
            placeholder={t("bots.new.descriptionPlaceholder")}
            disabled={sending()}
            onInput={(event) => setDescription(event.currentTarget.value)}
          />
        </div>
        <div class="create-bot__options">
          <button
            ref={(element) => {
              instructionsButton = element;
            }}
            type="button"
            class="create-bot__line"
            aria-expanded={instructionsOpen() ? "true" : "false"}
            aria-controls={instructionsOpen() ? instructionsId : undefined}
            aria-label={t("bots.new.instructions.label")}
            disabled={sending()}
            onClick={toggleInstructions}
          >
            <Icon name="edit" size="sm" />
            <span class="create-bot__line-label">{t("bots.new.instructions.label")}</span>
            <span class="create-bot__line-end">
              <span class="create-bot__line-summary">{instructionsSummary()}</span>
              <Icon name="chevron-down" size="sm" class="create-bot__chevron" />
            </span>
          </button>
          <Show when={instructionsOpen()}>
            <div class="create-bot__instruct">
              <Textarea
                ref={(element) => {
                  instructionsInput = element;
                }}
                id={instructionsId}
                name="bot_instructions"
                rows={3}
                value={instructions()}
                ariaLabel={t("bots.new.instructions.label")}
                placeholder={t("bots.new.instructions.placeholder")}
                disabled={sending()}
                onInput={(event) => setInstructions(event.currentTarget.value)}
              />
            </div>
          </Show>
          <Show when={computerRowVisible()}>{computerRow()}</Show>
          <Show when={props.defaultPersonalModelLabel}>
            {(label) => (
              <p class="create-bot__model-note">
                <Icon name="cpu" size="sm" />
                <span>{t("bots.new.personalModel", { model: label() })}</span>
              </p>
            )}
          </Show>
        </div>
        <Show when={refused()}>
          {(message) => (
            <p class="roster__form-error" role="alert">
              {message()}
            </p>
          )}
        </Show>
      </form>
    </DialogShell>
  );

  return (
    <Switch>
      <Match when={route() === "picture"}>
        <FaultBoundary modal onClose={leaveSubpage}>
          <Loading fallback={null}>
            <NewBotPictureDialog
              name={trimmedName()}
              picture={previewPicture()}
              draft={pictureDraft()}
              onCancel={leaveSubpage}
              onDone={finishPicture}
            />
          </Loading>
        </FaultBoundary>
      </Match>
      <Match when={route() === "template"}>
        <NewBotTemplateForm
          computers={props.computers}
          commands={props.commands}
          onCreateFromTemplate={props.onCreateFromTemplate}
          onTemplatePreview={props.onTemplatePreview}
          onBack={leaveSubpage}
          onCreated={props.onCreated}
        />
      </Match>
      <Match when={route() === "form"}>
        {form()}
        <Show when={discardOpen()}>
          <ConfirmDialog
            class="roster-create__discard"
            title={t("bots.new.discard.title")}
            message={t("bots.new.discard.message")}
            cancelLabel={t("bots.new.discard.stay")}
            confirmLabel={t("bots.new.discard.confirm")}
            closeLabel={t("bots.new.discard.stay")}
            tone="danger"
            onCancel={() => {
              setPendingOpenComputers(false);
              setDiscardOpen(false);
            }}
            onConfirm={() => {
              const goToComputers = pendingOpenComputers();
              setPendingOpenComputers(false);
              setDiscardOpen(false);
              if (goToComputers) leaveForComputers();
              else closeForm();
            }}
          />
        </Show>
      </Match>
    </Switch>
  );
}
