import {
  createSignal,
  createTrackedEffect,
  createUniqueId,
  Loading,
  onCleanup,
  Show,
} from "solid-js";
import {
  BOT_TEMPLATE_FILE_SUFFIX,
  BOT_TEMPLATE_MEDIA_TYPE,
  type BotTemplate,
  BotTemplateImportReview,
  type BotTemplatePreviewResult,
  botTemplateUrlError,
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
import type { Commands, Computer } from "@/shared/api";
import { t } from "@/shared/i18n";
import { invalidArgumentReason } from "@/shared/lib/errors";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import { Field, Input } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import "./NewBotTemplateForm.css";

export interface NewBotTemplateFormProps {
  computers: Computer[];
  // The command transport the template preview reads; without it the dialog
  // still opens but cannot check a template file or link.
  commands?: Commands;
  // Creates a Bot from an uploaded `.neha-bot` digest and opens its Chat. The
  // Space validates and scans the file again; a refusal is the dialog's to show.
  onCreateFromTemplate?: (
    file: string,
    name: string,
    computer?: string,
    plugins?: string[],
  ) => Promise<string | null>;
  onTemplatePreview?: (preview: BotTemplatePreviewResult) => void;
  // Returns to the blank New Bot form without adopting anything here.
  onBack: () => void;
  // The Bot exists and its Chat is opening; the caller closes this surface.
  onCreated: () => void;
}

// The words a failed URL-mode preview shows: a link that is gone, a template
// the Space refused for its own contents (its sanitized sentence), or any
// other fetch failure.
function urlPreviewErrorText(reason: unknown): string {
  const failure = botTemplateUrlError(reason);
  if (failure.kind === "unavailable") return t("bot.template.url.unavailable");
  if (failure.kind === "invalid") return failure.message;
  return t("bot.template.url.unreachable");
}

// Creating a Bot from a `.neha-bot` template: a first page with two clear
// sources, a link page, and the review of what will land. The dialog owns its
// own shell because it replaces the blank New Bot form; Back, Escape, and the
// corner Close step out of the review and then back to that form, which keeps
// the uncompiled draft.
//
// The review reads the Space's preview and the same bytes the preview named:
// a hard block never renders template-derived text, a stale preview never
// stands for the file, and soft findings must be confirmed again after any
// edit. A machine chosen before importing is not consent to use it here.
export default function NewBotTemplateForm(props: NewBotTemplateFormProps) {
  const [view, setView] = createSignal<"source" | "link" | "review">("source");
  const [source, setSource] = createSignal<"file" | "url">("file");
  const [templateFileName, setTemplateFileName] = createSignal("");
  const [templateUrl, setTemplateUrl] = createSignal("");
  const [templateName, setTemplateName] = createSignal("");
  const [templateComputer, setTemplateComputer] = createSignal("");
  const [templateError, setTemplateError] = createSignal<string | null>(null);
  const [templateBusy, setTemplateBusy] = createSignal(false);
  const [selectedPlugins, setSelectedPlugins] = createSignal<ReadonlySet<string>>(
    new Set<string>(),
  );
  const [confirmed, setConfirmed] = createSignal(false);
  const [sending, setSending] = createSignal(false);
  const [refused, setRefused] = createSignal<string | null>(null);
  const templateUrlId = createUniqueId();
  let templateFileInput: HTMLInputElement | undefined;
  let templateUrlInput: HTMLInputElement | undefined;
  let fileChoice: HTMLButtonElement | undefined;

  // The uploaded template for this dialog: the digest the Space answered, the
  // template its bytes held, and the preview its Space returned.
  const [loadedTemplate, setLoadedTemplate] = createSignal<{
    digest: string;
    // Null while the Space's preview reports a hard block or untrusted scan:
    // no template-derived text renders until the upload and preview pass.
    template: BotTemplate | null;
    preview: BotTemplatePreviewResult;
  } | null>(null);

  // A read or check that is no longer the dialog's current one must not land:
  // going back, choosing another source, or closing bumps the generation.
  let uploadGeneration = 0;
  onCleanup(() => {
    uploadGeneration += 1;
  });

  // The source and link pages open on the control the reader came to use. The
  // review intentionally takes no field focus: on a phone that would raise the
  // keyboard over the template the reader is about to inspect.
  createTrackedEffect(() => {
    const current = view();
    queueMicrotask(() => {
      if (view() !== current) return;
      if (current === "link") templateUrlInput?.focus();
      if (current === "source") fileChoice?.focus();
    });
  });

  const machines = () => newBotComputers(props.computers);
  const busy = () => sending() || templateBusy();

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

  function backToSource(): void {
    if (sending()) return;
    resetTemplate();
    setRefused(null);
    setView("source");
  }

  function shouldLeaveTemplate(): boolean {
    if (sending()) return false;
    if (view() === "source") return true;
    backToSource();
    return false;
  }

  function openLink(): void {
    if (busy()) return;
    resetTemplate();
    setRefused(null);
    setTemplateError(null);
    setSource("url");
    setView("link");
  }

  function chooseFile(): void {
    if (busy()) return;
    setSource("file");
    setTemplateError(null);
    setRefused(null);
    templateFileInput?.click();
  }

  function togglePlugin(pluginId: string, checked: boolean): void {
    setSelectedPlugins((current) => {
      const next = new Set(current);
      if (checked) next.add(pluginId);
      else next.delete(pluginId);
      return next;
    });
    setConfirmed(false);
  }

  // Reads a chosen or dropped file: checks its suffix and size, uploads the
  // bytes for a digest, asks the Space for its preview, and parses the same
  // bytes for the full contents the preview summarizes.
  async function readTemplateFile(file: File): Promise<void> {
    if (sending() || templateBusy()) return;
    resetTemplate();
    const current = uploadGeneration;
    setRefused(null);
    setSource("file");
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
        // The Space's refusal for a file is its own sentence about template
        // contents; show the localized safe message rather than server prose.
        setTemplateError(
          invalidArgumentReason(reason) === null
            ? t("bots.new.template.uploadFailed")
            : t("bot.receiveCopy.blocked.generic"),
        );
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
        setView("review");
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
      setView("review");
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
        setView("review");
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
      setView("review");
    } finally {
      if (current === uploadGeneration) setTemplateBusy(false);
    }
  }

  async function submitTemplate(): Promise<void> {
    if (sending() || !templateReady()) return;
    const current = loadedTemplate();
    if (current === null) return;
    setRefused(null);
    setTemplateError(null);
    setSending(true);
    const chosen = templateComputer();
    const chosenPlugins = selectedTemplatePluginIds(current.preview, selectedPlugins());
    props.onTemplatePreview?.(current.preview);
    const said = await props.onCreateFromTemplate?.(
      current.digest,
      templateName().trim(),
      chosen === "" ? undefined : chosen,
      chosenPlugins,
    );
    setSending(false);
    if (said === null || said === undefined) {
      props.onCreated();
      return;
    }
    setRefused(said);
  }

  function dropFile(event: DragEvent): void {
    event.preventDefault();
    if (busy()) return;
    const file = event.dataTransfer?.files?.[0];
    if (file) void readTemplateFile(file);
  }

  const errorNote = () => (
    <Show when={templateError()}>
      {(message) => (
        <p class="roster__form-error" role="alert" data-template-error>
          {message()}
        </p>
      )}
    </Show>
  );

  const busyNote = () => (
    <Show when={templateBusy()}>
      <p class="new-bot-template__status" role="status">
        {t("bots.new.template.reading")}
      </p>
    </Show>
  );

  const sourcePage = () => (
    <fieldset
      class="new-bot-template__source"
      onDragOver={(event) => {
        event.preventDefault();
      }}
      onDrop={dropFile}
    >
      <legend class="sr-only">{t("bots.new.template.source")}</legend>
      <div class="new-bot-template__choices">
        <button
          ref={(element) => {
            fileChoice = element;
          }}
          type="button"
          class="new-bot-template__choice"
          data-template-source="file"
          disabled={busy()}
          onClick={chooseFile}
        >
          <Icon name="file" size="sm" />
          <span class="new-bot-template__choice-copy">
            <span class="new-bot-template__choice-title">{t("bots.new.template.uploadFile")}</span>
            <span class="new-bot-template__choice-hint">{t("bots.new.template.choose")}</span>
          </span>
          <Icon name="chevron-right" size="sm" class="new-bot-template__choice-chevron" />
        </button>
        <button
          type="button"
          class="new-bot-template__choice"
          data-template-source="url"
          disabled={busy()}
          onClick={openLink}
        >
          <Icon name="link" size="sm" />
          <span class="new-bot-template__choice-copy">
            <span class="new-bot-template__choice-title">{t("bots.new.template.pasteLink")}</span>
            <span class="new-bot-template__choice-hint">
              {t("bots.new.template.pasteLinkHint")}
            </span>
          </span>
          <Icon name="chevron-right" size="sm" class="new-bot-template__choice-chevron" />
        </button>
      </div>
      {errorNote()}
      {busyNote()}
    </fieldset>
  );

  const linkPage = () => (
    <div class="new-bot-template__link">
      <Field
        forId={templateUrlId}
        label={t("bots.new.template.urlLabel")}
        hint={t("bots.new.template.urlHint")}
      >
        <Input
          ref={(element) => {
            templateUrlInput = element;
          }}
          id={templateUrlId}
          name="bot_template_url"
          type="url"
          inputmode="url"
          autocomplete="off"
          spellcheck={false}
          value={templateUrl()}
          placeholder="https://"
          disabled={busy()}
          onInput={(event) => {
            setTemplateUrl(event.currentTarget.value);
            setRefused(null);
            resetTemplate();
          }}
          onPaste={(event) => {
            if (busy()) return;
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
      {errorNote()}
      {busyNote()}
    </div>
  );

  const reviewPage = () => (
    <>
      <Show when={loadedTemplate()}>
        {(loaded) => (
          <Loading fallback={null}>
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
              onTogglePlugin={togglePlugin}
              confirmed={confirmed()}
              onConfirmedChange={setConfirmed}
              disabled={busy()}
              originName={source() === "file" ? templateFileName() : templateUrl().trim()}
              newBot
            />
          </Loading>
        )}
      </Show>
      <Show when={loadedTemplate()?.template !== null && !templateHardBlocked()}>
        <p class="new-bot-template__private">
          <Icon name="shield" size="sm" />
          <span>{t("bots.new.template.privateNote")}</span>
        </p>
      </Show>
    </>
  );

  const foot = () => (
    <Show when={view() !== "source"}>
      <footer class="dialog__foot roster-create__foot new-bot-template__foot">
        <div class="new-bot-template__foot-start">
          <Show when={view() === "link"}>
            <Button variant="quiet" disabled={sending()} onClick={backToSource}>
              {t("common.cancel")}
            </Button>
          </Show>
          <Show when={view() === "review"}>
            <Button
              variant="ghost"
              icon="repeat"
              class="new-bot-template__replace"
              disabled={busy()}
              onClick={backToSource}
            >
              {t("bots.new.template.replace")}
            </Button>
          </Show>
        </div>
        <div class="new-bot-template__foot-end">
          <Show when={view() === "link"}>
            <Button variant="primary" disabled={busy()} onClick={() => void previewTemplateUrl()}>
              {t("bots.new.template.checkLink")}
            </Button>
          </Show>
          <Show when={view() === "review"}>
            <Button
              variant="primary"
              size="lg"
              disabled={!templateReady()}
              onClick={() => void submitTemplate()}
            >
              {t("setup.bot.create")}
            </Button>
          </Show>
        </div>
      </footer>
    </Show>
  );

  return (
    <DialogShell
      title={
        view() === "source"
          ? t("bots.new.template.createTitle")
          : view() === "link"
            ? t("bots.new.template.pasteLink")
            : t("bots.new.template.reviewTitle")
      }
      // The corner Close leaves the template dialog for the blank New Bot
      // form, which is the same step Back takes from the first page; the
      // blank form's own Close ends the whole create flow.
      closeLabel={t("bots.new.template.backToForm")}
      size="md"
      class="roster-create new-bot-template"
      bodyClass="new-bot-template__body"
      customFooter={foot()}
      busy={sending()}
      data-template-view={view()}
      headerStart={
        <IconButton
          icon="chevron-left"
          label={t("common.back")}
          class="new-bot-template__back"
          disabled={sending()}
          onClick={() => {
            if (shouldLeaveTemplate()) props.onBack();
          }}
        />
      }
      onClose={props.onBack}
      onEscape={shouldLeaveTemplate}
      onBackdrop={shouldLeaveTemplate}
    >
      <Show when={view() === "source"}>{sourcePage()}</Show>
      <Show when={view() === "link"}>{linkPage()}</Show>
      <Show when={view() === "review"}>{reviewPage()}</Show>
      <Show when={refused()}>
        <p class="roster__form-error" role="alert">
          {refused()}
        </p>
      </Show>
      <input
        ref={(element) => {
          templateFileInput = element;
        }}
        class="new-bot-template__file-input"
        type="file"
        name="bot_template_file"
        accept={`.neha-bot,${BOT_TEMPLATE_MEDIA_TYPE}`}
        aria-label={t("bots.new.template.choose")}
        disabled={busy()}
        onChange={(event) => {
          const file = event.currentTarget.files?.[0];
          event.currentTarget.value = "";
          if (file) void readTemplateFile(file);
        }}
      />
    </DialogShell>
  );
}
