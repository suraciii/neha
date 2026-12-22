import { createSignal, createTrackedEffect, createUniqueId, For, onCleanup, Show } from "solid-js";
import {
  type AvatarChangeMeta,
  BotAvatar,
  type BotState as BotAvatarState,
  BotPictureEditor,
  botColour,
  loadPreferredEngine,
  randomPicture,
  savePreferredEngine,
} from "@/entities/bot";
import {
  BOT_TEMPLATE_FILE_SUFFIX,
  BOT_TEMPLATE_MEDIA_TYPE,
  type BotTemplate,
  BotTemplateImportReview,
  type BotTemplatePreviewResult,
  botTemplateUrlError,
  computerLabel,
  downloadBotTemplateBytes,
  hardTemplateWarnings,
  installedTemplatePlugins,
  MAX_BOT_TEMPLATE_BYTES,
  newBotComputerAvailable,
  newBotComputers,
  parseBotTemplateBytes,
  previewBotTemplate,
  selectedTemplatePluginIds,
  softTemplateWarnings,
  uploadBotTemplateBytes,
} from "@/pages/chat";
import type { BotPicture, Commands, Computer } from "@/shared/api";
import { t } from "@/shared/i18n";
import { invalidArgumentReason } from "@/shared/lib/errors";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import { Field, Input, Select, Textarea } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import "./NewBotForm.css";

// The words a failed URL-mode preview shows: a link that is gone, a template
// the Space refused for its own contents (its sanitized sentence), or any
// other fetch failure.
function urlPreviewErrorText(reason: unknown): string {
  const failure = botTemplateUrlError(reason);
  if (failure.kind === "unavailable") return t("bot.template.url.unavailable");
  if (failure.kind === "invalid") return failure.message;
  return t("bot.template.url.unreachable");
}

// Naming a Bot and choosing its picture in the standard dialog. The form opens
// on a fresh random picture from the user's preferred avatar engine and lets
// name edits derive an untouched coat colour; once the User picks a colour,
// subsequent name edits keep it. The form owns what it is doing: an empty name
// sends nothing, a refusal is the form's own to say, and a create that is on
// its way cannot be taken back.
//
// A blank Bot and one created from an uploaded `.neha-bot` share this dialog:
// the template mode reads and uploads the file, previews what will land, and
// lets the owner adjust the name, Computer, and plugin choices before create.
//
// The wide viewport centres the dialog over the client. On a phone the same
// dialog rises from the bottom as a sheet: the fields scroll on their own, and
// Cancel and Create stay in reach under them.
export default function NewBotForm(props: {
  computers: Computer[];
  // The command transport the template preview reads; a form opened without it
  // still creates blank Bots but cannot check a template file.
  commands?: Commands;
  // The Personal Model a new Bot binds to when the Space has no default Model,
  // named so the binding is never silent. Absent when the Space has a default.
  defaultPersonalModelLabel?: string;
  onCreate: (
    name: string,
    computer?: string,
    picture?: BotPicture,
    instructions?: string,
    description?: string,
  ) => Promise<string | null>;
  // Creates a Bot from an uploaded `.neha-bot` digest and opens its Chat. The
  // Space validates and scans the file again; a refusal is the form's to show.
  onCreateFromTemplate?: (
    file: string,
    name: string,
    computer?: string,
    plugins?: string[],
  ) => Promise<string | null>;
  onCancel: () => void;
  onCreated: () => void;
}) {
  const [mode, setMode] = createSignal<"blank" | "template">("blank");
  const [templateSource, setTemplateSource] = createSignal<"file" | "url">("file");
  const [name, setName] = createSignal("");
  let nameInput: HTMLInputElement | undefined;
  let templateFileInput: HTMLInputElement | undefined;
  const freshPicture = () => randomPicture(loadPreferredEngine(), { colour: "violet" });
  const [draftPicture, setDraftPicture] = createSignal<BotPicture>(freshPicture());
  const [colourTouched, setColourTouched] = createSignal(false);
  const [previewState, setPreviewState] = createSignal<BotAvatarState>("idle");
  // A new Bot works on the owner's Space Computer unless the User gives it one
  // they already hold: a paired Local Computer or their own SSH Computer.
  const [computer, setComputer] = createSignal("");
  const [instructions, setInstructions] = createSignal("");
  const [description, setDescription] = createSignal("");
  const [sending, setSending] = createSignal(false);
  const [refused, setRefused] = createSignal<string | null>(null);
  const [nameError, setNameError] = createSignal<string | null>(null);
  const nameErrorId = createUniqueId();
  const computerId = createUniqueId();
  const computerHintId = createUniqueId();
  const descriptionId = createUniqueId();
  const templateUrlId = createUniqueId();

  // The uploaded template for this dialog: the digest the Space answered, the
  // template its bytes held, and the preview its Space returned.
  const [loadedTemplate, setLoadedTemplate] = createSignal<{
    digest: string;
    // Null while the Space's preview reports a hard block or untrusted scan:
    // no template-derived text renders until the upload and preview pass.
    template: BotTemplate | null;
    preview: BotTemplatePreviewResult;
  } | null>(null);
  const [templateFileName, setTemplateFileName] = createSignal("");
  const [templateName, setTemplateName] = createSignal("");
  // A machine chosen for a blank Bot is not consent to use it for an
  // imported one. Replacing the file also starts with the default Home.
  const [templateComputer, setTemplateComputer] = createSignal("");
  const [templateError, setTemplateError] = createSignal<string | null>(null);
  const [templateUrl, setTemplateUrl] = createSignal("");
  const [templateBusy, setTemplateBusy] = createSignal(false);
  const [selectedPlugins, setSelectedPlugins] = createSignal<ReadonlySet<string>>(
    new Set<string>(),
  );
  const [confirmed, setConfirmed] = createSignal(false);
  let uploadGeneration = 0;
  onCleanup(() => {
    uploadGeneration += 1;
  });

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
  const machines = () => newBotComputers(props.computers);
  const unavailable = () => !newBotComputerAvailable(machines(), computer());
  const offlineHint = () =>
    machines().some((known) => !known.online) ? t("bots.new.computer.offline") : undefined;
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

  function resetTemplate(): void {
    uploadGeneration += 1;
    setLoadedTemplate(null);
    setTemplateFileName("");
    setTemplateName("");
    setTemplateComputer("");
    setTemplateError(null);
    setTemplateBusy(false);
    setSelectedPlugins(new Set<string>());
    setConfirmed(false);
  }

  function changeTemplateSource(next: "file" | "url"): void {
    setRefused(null);
    setNameError(null);
    resetTemplate();
    setTemplateSource(next);
  }

  function resetBlank(): void {
    setName("");
    setComputer("");
    setInstructions("");
    setDescription("");
    setColourTouched(false);
    setPreviewState("idle");
    setDraftPicture(freshPicture());
  }

  function togglePlugin(pluginId: string, checked: boolean) {
    setSelectedPlugins((current) => {
      const next = new Set(current);
      if (checked) next.add(pluginId);
      else next.delete(pluginId);
      return next;
    });
  }

  const templateHardBlocked = () => {
    const current = loadedTemplate();
    if (current === null) return false;
    return (
      current.preview.hard_blocked || hardTemplateWarnings(current.preview.warnings).length > 0
    );
  };
  const templateSoftWarnings = () => {
    const current = loadedTemplate();
    return current === null ? [] : softTemplateWarnings(current.preview.warnings);
  };
  const templateReady = () => {
    const current = loadedTemplate();
    if (current === null || current.template === null || templateBusy() || sending()) return false;
    if (current.preview.file !== current.digest) return false;
    if (props.commands === undefined || props.onCreateFromTemplate === undefined) return false;
    if (templateName().trim() === "") return false;
    if (templateHardBlocked()) return false;
    if (templateSoftWarnings().length > 0 && !confirmed()) return false;
    return newBotComputerAvailable(machines(), templateComputer());
  };

  // Reads a chosen or dropped file: checks its suffix and size, uploads the
  // bytes for a digest, asks the Space for its preview, and parses the same
  // bytes for the full contents the preview summarizes.
  async function readTemplateFile(file: File): Promise<void> {
    if (sending() || templateBusy()) return;
    resetTemplate();
    const current = uploadGeneration;
    setRefused(null);
    setNameError(null);
    if (!file.name.toLowerCase().endsWith(BOT_TEMPLATE_FILE_SUFFIX)) {
      setTemplateError(t("bots.new.template.invalidFile"));
      return;
    }
    if (file.size > MAX_BOT_TEMPLATE_BYTES) {
      setTemplateError(t("bots.new.template.tooLarge"));
      return;
    }
    if (props.commands === undefined) {
      setTemplateError(t("bots.new.template.previewFailed"));
      return;
    }
    const checkCommands = props.commands;
    setTemplateFileName(file.name);
    setTemplateBusy(true);
    try {
      let bytes: Uint8Array;
      try {
        bytes = new Uint8Array(await file.arrayBuffer());
      } catch {
        if (current === uploadGeneration) setTemplateError(t("bots.new.template.loadFailed"));
        return;
      }
      if (current !== uploadGeneration) return;
      if (bytes.byteLength === 0) {
        setTemplateError(t("bots.new.template.loadFailed"));
        return;
      }
      if (bytes.byteLength > MAX_BOT_TEMPLATE_BYTES) {
        setTemplateError(t("bots.new.template.tooLarge"));
        return;
      }
      let digest: string;
      try {
        digest = (await uploadBotTemplateBytes(bytes)).file;
      } catch (reason) {
        if (current !== uploadGeneration) return;
        setTemplateError(invalidArgumentReason(reason) ?? t("bots.new.template.uploadFailed"));
        return;
      }
      if (current !== uploadGeneration) return;
      let checked: BotTemplatePreviewResult;
      try {
        checked = await previewBotTemplate(checkCommands, digest);
      } catch (reason) {
        if (current !== uploadGeneration) return;
        setTemplateError(invalidArgumentReason(reason) ?? t("bots.new.template.previewFailed"));
        return;
      }
      if (current !== uploadGeneration) return;
      if (checked.file !== digest) {
        // A preview for another digest cannot stand for this file.
        setTemplateError(t("bots.new.template.previewFailed"));
        return;
      }
      const blocked = checked.hard_blocked || hardTemplateWarnings(checked.warnings).length > 0;
      if (blocked) {
        // The scan blocked this template: keep every raw field out of the DOM
        // and show only the masked findings and blocked state.
        setLoadedTemplate({ digest, template: null, preview: checked });
        setTemplateName("");
        setSelectedPlugins(new Set<string>());
        setConfirmed(false);
        return;
      }
      const parsed = parseBotTemplateBytes(bytes);
      if (parsed === null) {
        setTemplateError(t("bots.new.template.loadFailed"));
        return;
      }
      setLoadedTemplate({ digest, template: parsed, preview: checked });
      setTemplateName(parsed.name);
      setSelectedPlugins(installedTemplatePlugins(checked));
      setConfirmed(false);
    } finally {
      if (current === uploadGeneration) setTemplateBusy(false);
    }
  }

  // Checks a public template link: the Space fetches and scans it, and a clean
  // preview's canonical bytes are read back for the full contents. A blocked
  // preview never fetches the bytes and keeps every raw field out of the DOM.
  async function previewTemplateUrl(urlOverride?: string): Promise<void> {
    if (sending() || templateBusy()) return;
    const sourceUrl = (urlOverride ?? templateUrl()).trim();
    const current = ++uploadGeneration;
    setTemplateError(null);
    setRefused(null);
    setNameError(null);
    setLoadedTemplate(null);
    setTemplateFileName("");
    setTemplateName("");
    setTemplateComputer("");
    setTemplateBusy(false);
    setConfirmed(false);
    setSelectedPlugins(new Set<string>());
    if (sourceUrl === "") {
      setTemplateError(t("bots.new.template.urlRequired"));
      return;
    }
    // The Space enforces the outbound policy: `https` everywhere, plus plain
    // `http` only for a loopback address when the deployment opted in to
    // private endpoints (the local Hosted verification setup). Let that
    // explicit server policy decide instead of refusing the loopback case
    // here; any other `http` link is refused before a request is made.
    const loopbackHttp = /^http:\/\/(localhost|127\.0\.0\.1|\[::1\])(?::\d+)?(?:\/|$)/i.test(
      sourceUrl,
    );
    if (!/^https:\/\//i.test(sourceUrl) && !loopbackHttp) {
      setTemplateError(t("bots.new.template.urlInvalid"));
      return;
    }
    if (props.commands === undefined) {
      setTemplateError(t("bots.new.template.previewFailed"));
      return;
    }
    const checkCommands = props.commands;
    setTemplateBusy(true);
    try {
      let checked: BotTemplatePreviewResult;
      try {
        checked = await previewBotTemplate(checkCommands, { url: sourceUrl });
      } catch (reason) {
        if (current !== uploadGeneration) return;
        setTemplateError(urlPreviewErrorText(reason));
        return;
      }
      if (current !== uploadGeneration) return;
      const blocked = checked.hard_blocked || hardTemplateWarnings(checked.warnings).length > 0;
      if (blocked) {
        // A blocked link preview stored no bytes and its raw fields never
        // render; only the masked findings and blocked state stay visible.
        setLoadedTemplate({ digest: checked.file, template: null, preview: checked });
        setTemplateName("");
        setSelectedPlugins(new Set<string>());
        setConfirmed(false);
        return;
      }
      let bytes: Uint8Array;
      try {
        bytes = await downloadBotTemplateBytes(checked.file);
      } catch {
        if (current !== uploadGeneration) return;
        setTemplateError(t("bots.new.template.loadFailed"));
        return;
      }
      if (current !== uploadGeneration) return;
      const parsed = parseBotTemplateBytes(bytes);
      if (parsed === null) {
        setTemplateError(t("bots.new.template.loadFailed"));
        return;
      }
      setLoadedTemplate({ digest: checked.file, template: parsed, preview: checked });
      setTemplateName(parsed.name);
      setSelectedPlugins(installedTemplatePlugins(checked));
      setConfirmed(false);
    } finally {
      if (current === uploadGeneration) setTemplateBusy(false);
    }
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (sending()) return;
    if (mode() === "template") {
      if (!templateReady()) return;
      const current = loadedTemplate();
      if (current === null) return;
      setRefused(null);
      setTemplateError(null);
      setSending(true);
      const chosen = templateComputer();
      const said = await props.onCreateFromTemplate?.(
        current.digest,
        templateName().trim(),
        chosen === "" ? undefined : chosen,
        selectedTemplatePluginIds(current.preview, selectedPlugins()),
      );
      setSending(false);
      if (said === null || said === undefined) {
        resetTemplate();
        resetBlank();
        props.onCreated();
        return;
      }
      setRefused(said);
      return;
    }
    if (unavailable()) return;
    if (blank()) {
      setNameError(t("bots.new.nameRequired"));
      nameInput?.focus();
      return;
    }
    setNameError(null);
    const chosen = computer();
    const submittedPicture = previewPicture();
    setSending(true);
    setRefused(null);
    const said = await props.onCreate(
      name().trim(),
      chosen === "" ? undefined : chosen,
      submittedPicture,
      instructions().trim() === "" ? undefined : instructions().trim(),
      description().trim() === "" ? undefined : description().trim(),
    );
    // A create the Space answered is done: the Bot is there, so the form closes
    // over a clean slate whatever the lists went on to say.
    setSending(false);
    if (said === null) {
      savePreferredEngine(submittedPicture.engine);
      resetBlank();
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

  const computerField = (id: string, hintId: string) => (
    <Show when={machines().length > 0 || unavailable()}>
      <Field
        forId={id}
        label={t("bots.new.computer")}
        hint={offlineHint()}
        hintId={offlineHint() ? hintId : undefined}
      >
        <Select
          id={id}
          name="bot_computer"
          disabled={sending() || templateBusy()}
          value={computer()}
          ariaDescribedBy={offlineHint() ? hintId : undefined}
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
  );

  const blankFields = () => (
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
        <Field label={t("setup.bot.name")} error={nameError() ?? undefined} errorId={nameErrorId}>
          <Input
            ref={(element) => {
              nameInput = element;
            }}
            name="bot_name"
            type="text"
            value={name()}
            placeholder={t("bots.new.nameHint")}
            onInput={(event) => {
              setNameError(null);
              setName(event.currentTarget.value);
            }}
          />
        </Field>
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
      <Field label={t("bots.new.instructions")}>
        <Textarea
          name="bot_instructions"
          rows={4}
          value={instructions()}
          disabled={sending()}
          onInput={(event) => setInstructions(event.currentTarget.value)}
        />
      </Field>
      <BotPictureEditor
        name={trimmedName()}
        picture={previewPicture()}
        disabled={sending()}
        previewState={previewState()}
        onPreviewState={setPreviewState}
        onChange={updatePicture}
      />
      {computerField(computerId, computerHintId)}
      <Show when={props.defaultPersonalModelLabel}>
        {(label) => (
          <p class="create-bot__model-note">
            <Icon name="cpu" size="sm" />
            <span>{t("bots.new.personalModel", { model: label() })}</span>
          </p>
        )}
      </Show>
    </>
  );

  const templateFields = () => {
    const current = () => loadedTemplate();
    const urlPicker = () => (
      <div class="create-bot__template-url">
        <Field
          forId={templateUrlId}
          label={t("bots.new.template.urlLabel")}
          hint={t("bots.new.template.urlHint")}
        >
          <Input
            id={templateUrlId}
            name="bot_template_url"
            type="url"
            inputmode="url"
            autocomplete="off"
            spellcheck={false}
            value={templateUrl()}
            placeholder="https://"
            disabled={sending() || templateBusy()}
            onInput={(event) => {
              setTemplateUrl(event.currentTarget.value);
              setRefused(null);
              resetTemplate();
            }}
            onPaste={(event) => {
              if (sending() || templateBusy()) return;
              const pasted = event.clipboardData?.getData("text")?.trim() ?? "";
              if (pasted === "") return;
              const loopbackHttp =
                /^http:\/\/(localhost|127\.0\.0\.1|\[::1\])(?::\d+)?\/t\/\S+$/i.test(pasted);
              const httpsTemplate = /^https:\/\/[^/\s]+\/t\/\S+$/i.test(pasted);
              if (!httpsTemplate && !loopbackHttp) return;
              event.preventDefault();
              setTemplateUrl(pasted);
              setRefused(null);
              void previewTemplateUrl(pasted);
            }}
            onKeyDown={(event) => {
              if (event.isComposing || event.keyCode === 229) return;
              if (event.key === "Enter") {
                event.preventDefault();
                void previewTemplateUrl();
              }
            }}
          />
        </Field>
        <Button
          variant="quiet"
          size="sm"
          icon="link"
          disabled={sending() || templateBusy()}
          onClick={() => void previewTemplateUrl()}
        >
          {t("bots.new.template.checkLink")}
        </Button>
      </div>
    );
    return (
      <>
        <SegmentedControl<"file" | "url">
          class="create-bot__template-source"
          label={t("bots.new.template.source")}
          value={templateSource()}
          disabled={sending() || templateBusy()}
          items={[
            { value: "file", label: t("bots.new.template.uploadFile") },
            { value: "url", label: t("bots.new.template.pasteLink") },
          ]}
          onChange={changeTemplateSource}
        />
        <Show when={templateSource() === "file"} fallback={urlPicker()}>
          <Show when={current() === null}>
            <fieldset
              class="create-bot__template-drop"
              onDragOver={(event) => {
                event.preventDefault();
              }}
              onDrop={(event) => {
                event.preventDefault();
                if (sending() || templateBusy()) return;
                const file = event.dataTransfer?.files?.[0];
                if (file) void readTemplateFile(file);
              }}
            >
              <legend class="sr-only">{t("bots.new.template.choose")}</legend>
              <Icon name="file" size="md" />
              <Button
                variant="quiet"
                size="sm"
                icon="file"
                disabled={sending() || templateBusy()}
                onClick={() => templateFileInput?.click()}
              >
                {t("bots.new.template.choose")}
              </Button>
            </fieldset>
          </Show>
          <input
            ref={(element) => {
              templateFileInput = element;
            }}
            class="create-bot__template-input"
            type="file"
            name="bot_template_file"
            accept={`.neha-bot,${BOT_TEMPLATE_MEDIA_TYPE}`}
            aria-label={t("bots.new.template.choose")}
            disabled={sending() || templateBusy()}
            onChange={(event) => {
              const file = event.currentTarget.files?.[0];
              event.currentTarget.value = "";
              if (file) void readTemplateFile(file);
            }}
          />
        </Show>
        <Show when={templateBusy()}>
          <p class="create-bot__template-status" role="status">
            {t("bots.new.template.reading")}
          </p>
        </Show>
        <Show when={templateError()}>
          {(message) => (
            <p class="roster__form-error" role="alert" data-template-error>
              {message()}
            </p>
          )}
        </Show>
        <Show when={current()}>
          {(loaded) => (
            <BotTemplateImportReview
              file={loaded().digest}
              template={loaded().template}
              preview={loaded().preview}
              name={templateName()}
              nameInputName="bot_template_name"
              onNameChange={(value) => {
                setTemplateName(value);
                setConfirmed(false);
              }}
              computers={props.computers}
              computer={templateComputer()}
              computerSelectName="bot_computer"
              onComputerChange={(value) => {
                setTemplateComputer(value);
                setConfirmed(false);
              }}
              selectedPlugins={selectedPlugins()}
              onTogglePlugin={(pluginId, checked) => {
                togglePlugin(pluginId, checked);
                setConfirmed(false);
              }}
              confirmed={confirmed()}
              onConfirmedChange={setConfirmed}
              disabled={sending() || templateBusy()}
              originName={templateSource() === "file" ? templateFileName() : templateUrl().trim()}
              onReplace={templateSource() === "file" ? () => templateFileInput?.click() : undefined}
            />
          )}
        </Show>
      </>
    );
  };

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
        confirm: {
          label: t("setup.bot.create"),
          disabled: sending() || (mode() === "template" ? !templateReady() : unavailable()),
        },
      }}
    >
      <SegmentedControl<"blank" | "template">
        label={t("bots.new.mode")}
        value={mode()}
        disabled={sending() || templateBusy()}
        items={[
          { value: "blank", label: t("bots.new.blank") },
          { value: "template", label: t("bots.new.fromTemplate") },
        ]}
        onChange={(next) => {
          setRefused(null);
          setNameError(null);
          setMode(next);
        }}
      />
      <Show when={mode() === "blank"} fallback={templateFields()}>
        {blankFields()}
      </Show>
      {refusedNote()}
    </DialogShell>
  );
}
