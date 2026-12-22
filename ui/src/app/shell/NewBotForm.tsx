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
  BotTemplateImportPlugins,
  BotTemplateInstructionsOnlyNote,
  type BotTemplatePreviewResult,
  BotTemplateScriptWarning,
  BotTemplateSections,
  BotTemplateWarnings,
  botTemplateUrlError,
  computerIsOwnMachine,
  computerLabel,
  downloadBotTemplateBytes,
  hardTemplateWarnings,
  MAX_BOT_TEMPLATE_BYTES,
  parseBotTemplateBytes,
  previewBotTemplate,
  softTemplateWarnings,
  uploadBotTemplateBytes,
} from "@/pages/chat";
import type { BotPicture, Commands, Computer } from "@/shared/api";
import { t } from "@/shared/i18n";
import { isCurrentComputer } from "@/shared/lib/computers";
import { invalidArgumentReason } from "@/shared/lib/errors";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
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
// the template mode reads and uploads the file or fetches a public template
// link, previews what will land, and lets the owner adjust the name, Computer,
// and plugin choices before create.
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
  let templateNameInput: HTMLInputElement | undefined;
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
  const templateNameId = createUniqueId();
  const templateDescriptionId = createUniqueId();
  const templateComputerId = createUniqueId();
  const templateComputerHintId = createUniqueId();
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
  const [templateName, setTemplateName] = createSignal("");
  const [templateUrl, setTemplateUrl] = createSignal("");
  const [templateError, setTemplateError] = createSignal<string | null>(null);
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
    queueMicrotask(() => (templateNameInput ?? nameInput)?.focus());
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
    setTemplateName("");
    setTemplateError(null);
    setTemplateBusy(false);
    setSelectedPlugins(new Set<string>());
    setConfirmed(false);
  }

  function changeTemplateSource(next: "file" | "url"): void {
    if (next === templateSource()) return;
    setRefused(null);
    setNameError(null);
    setTemplateSource(next);
    resetTemplate();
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

  function selectedPluginIds(): string[] {
    const current = loadedTemplate();
    if (current === null) return [];
    const chosen = selectedPlugins();
    return current.preview.plugins
      .filter(
        (plugin) =>
          chosen.has(plugin.plugin_id) &&
          (plugin.state === "installed" || (plugin.state === "available" && plugin.can_install)),
      )
      .map((plugin) => plugin.plugin_id);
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
    if (props.commands === undefined || props.onCreateFromTemplate === undefined) return false;
    if (templateName().trim() === "") return false;
    if (templateHardBlocked()) return false;
    if (templateSoftWarnings().length > 0 && !confirmed()) return false;
    if (unavailable()) return false;
    return true;
  };

  // Reads a chosen or dropped file: checks its suffix and size, uploads the
  // bytes for a digest, asks the Space for its preview, and parses the same
  // bytes for the full contents the preview summarizes.
  async function readTemplateFile(file: File): Promise<void> {
    if (sending() || templateBusy()) return;
    const current = ++uploadGeneration;
    setTemplateError(null);
    setRefused(null);
    setNameError(null);
    setLoadedTemplate(null);
    setTemplateName("");
    setTemplateBusy(false);
    setConfirmed(false);
    setSelectedPlugins(new Set<string>());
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
      setSelectedPlugins(
        new Set<string>(
          checked.plugins
            .filter((plugin) => plugin.state === "installed")
            .map((plugin) => plugin.plugin_id),
        ),
      );
      setConfirmed(false);
    } finally {
      if (current === uploadGeneration) setTemplateBusy(false);
    }
  }

  // Checks a public template link: the Space fetches and scans it, and a clean
  // preview's canonical bytes are read back for the full contents. A blocked
  // preview never fetches the bytes and keeps every raw field out of the DOM.
  async function previewTemplateUrl(): Promise<void> {
    if (sending() || templateBusy()) return;
    const sourceUrl = templateUrl().trim();
    const current = ++uploadGeneration;
    setTemplateError(null);
    setRefused(null);
    setNameError(null);
    setLoadedTemplate(null);
    setTemplateName("");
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
      setSelectedPlugins(
        new Set<string>(
          checked.plugins
            .filter((plugin) => plugin.state === "installed")
            .map((plugin) => plugin.plugin_id),
        ),
      );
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
      const chosen = computer();
      const said = await props.onCreateFromTemplate?.(
        current.digest,
        templateName().trim(),
        chosen === "" ? undefined : chosen,
        selectedPluginIds(),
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
            <p class="create-bot__template-drop-text">{t("bots.new.template.drop")}</p>
            <Button
              variant="quiet"
              size="sm"
              icon="file"
              disabled={sending() || templateBusy()}
              onClick={() => templateFileInput?.click()}
            >
              {current() === null ? t("bots.new.template.choose") : t("bots.new.template.replace")}
            </Button>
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
          </fieldset>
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
            <>
              <Show when={templateHardBlocked() ? null : loaded().template}>
                {(template) => (
                  <>
                    <div class="create-bot__template-head">
                      <BotAvatar
                        name={templateName() || template().name}
                        picture={template().picture}
                        size="lg"
                        class="create-bot__template-avatar"
                      />
                      <Field
                        forId={templateNameId}
                        label={t("setup.bot.name")}
                        error={
                          templateName().trim() === "" ? t("bots.new.nameRequired") : undefined
                        }
                      >
                        <Input
                          ref={(element) => {
                            templateNameInput = element;
                          }}
                          id={templateNameId}
                          name="bot_template_name"
                          type="text"
                          maxlength={120}
                          value={templateName()}
                          disabled={sending() || templateBusy()}
                          onInput={(event) => setTemplateName(event.currentTarget.value)}
                        />
                      </Field>
                    </div>
                    <Field forId={templateDescriptionId} label={t("bot.settings.description")}>
                      <Input
                        id={templateDescriptionId}
                        name="bot_template_description"
                        type="text"
                        value={template().description}
                        readonly
                        disabled={sending() || templateBusy()}
                      />
                    </Field>
                    {computerField(templateComputerId, templateComputerHintId)}
                    <BotTemplateScriptWarning count={loaded().preview.template.skill_scripts} />
                    <Show when={loaded().preview.skills_instructions_only}>
                      <BotTemplateInstructionsOnlyNote />
                    </Show>
                    <BotTemplateSections
                      template={template()}
                      disabled={sending() || templateBusy()}
                    />
                    <BotTemplateImportPlugins
                      plugins={loaded().preview.plugins}
                      canInstallPlugins={loaded().preview.can_install_plugins}
                      selected={selectedPlugins()}
                      onToggle={togglePlugin}
                      disabled={sending() || templateBusy()}
                    />
                  </>
                )}
              </Show>
              <BotTemplateWarnings
                warnings={loaded().preview.warnings}
                hardBlocked={templateHardBlocked()}
              />
              <Show when={!templateHardBlocked() && templateSoftWarnings().length > 0}>
                <Checkbox
                  class="create-bot__template-confirm"
                  name="template_confirm"
                  checked={confirmed()}
                  disabled={sending() || templateBusy()}
                  onChange={(checked) => setConfirmed(checked)}
                >
                  <span>{t("bot.template.warnings.confirm")}</span>
                </Checkbox>
              </Show>
            </>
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
