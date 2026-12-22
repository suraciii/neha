// The Web search setting: how Bots look things up on the web and how they read
// a page, with an optional standalone DeepSeek Search key. It stays folded to
// the current choice, so Models remains a list of Providers first; the read
// starts when the section appears, and a failed read never blocks the rest of
// the page.

import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import type {
  CommandArgs,
  Commands,
  WebSearchConfigView,
  WebSearchMode,
  WebSearchProviderKind,
  WebSearchSettingsView,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import DetailRow from "@/shared/ui/DetailRow";
import Disclosure from "@/shared/ui/Disclosure";
import { Field } from "@/shared/ui/Field";
import Icon, { type IconName } from "@/shared/ui/Icon";
import PasswordInput from "@/shared/ui/PasswordInput";
import Radio from "@/shared/ui/Radio";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import { LoadingState } from "@/shared/ui/Spinner";
import type { SectionProps } from "./SectionProps";
import "./SettingsGroup.css";
import "./WebSearchSection.css";

export interface WebSearchSectionProps extends SectionProps {
  // The scope this section edits: the Space's configuration or the caller's
  // own. The server's edit permission decides whether the controls show.
  scope: "space" | "personal";
  // From the Models workbench. Standalone fixtures may omit it, and the
  // section then stays out of the way instead of offering a dead control.
  commands?: Commands;
}

const MODE_ORDER: WebSearchMode[] = ["auto", "prefer_native", "off"];
const MODE_LABEL: Record<WebSearchMode, MessageKey> = {
  auto: "settings.webSearch.mode.auto",
  prefer_native: "settings.webSearch.mode.preferNative",
  off: "settings.webSearch.mode.off",
};
const MODE_HINT: Record<WebSearchMode, MessageKey> = {
  auto: "settings.webSearch.mode.auto.hint",
  prefer_native: "settings.webSearch.mode.preferNative.hint",
  off: "settings.webSearch.mode.off.hint",
};
const MODE_ICON: Record<WebSearchMode, IconName> = {
  auto: "sparkles",
  prefer_native: "cpu",
  off: "wifi-off",
};
// The dedicated providers this release offers. The backend accepts only
// Automatic and DeepSeek; the rest arrive in a later release.
const PROVIDER_CHOICES: WebSearchProviderKind[] = ["auto", "deepseek"];
const PROVIDER_LABEL: Partial<Record<WebSearchProviderKind, MessageKey>> = {
  auto: "settings.webSearch.provider.auto",
  deepseek: "settings.webSearch.provider.deepseek",
};

const EMPTY_CONFIG: WebSearchConfigView = {
  mode: "auto",
  provider: "auto",
  has_api_key: false,
};

function modeLabel(mode: WebSearchMode): string {
  return t(MODE_LABEL[mode]);
}

function providerLabel(provider: WebSearchProviderKind): string {
  const key = PROVIDER_LABEL[provider];
  return key === undefined ? provider : t(key);
}

// One line that names what is configured: the mode first, then the dedicated
// provider and whether its key is stored.
function configSummary(config: WebSearchConfigView): string {
  if (config.mode === "off") return t("settings.webSearch.mode.off");
  const parts = [modeLabel(config.mode)];
  if (config.provider !== "auto") {
    parts.push(providerLabel(config.provider));
    parts.push(
      config.has_api_key
        ? t("settings.webSearch.key.savedShort")
        : t("settings.webSearch.key.missingShort"),
    );
  }
  return parts.join(" · ");
}

// The draft's provider: the choices this release edits, falling back to
// Automatic when a record names a provider it cannot show yet.
function draftProvider(provider: WebSearchProviderKind): WebSearchProviderKind {
  return PROVIDER_CHOICES.includes(provider) ? provider : "auto";
}

export default function WebSearchSection(props: WebSearchSectionProps) {
  const [status, setStatus] = createSignal<"idle" | "loading" | "ready" | "error">("idle");
  const [view, setView] = createSignal<WebSearchSettingsView | null>(null);
  const [open, setOpen] = createSignal(false);
  const [mode, setMode] = createSignal<WebSearchMode>("auto");
  const [provider, setProvider] = createSignal<WebSearchProviderKind>("auto");
  const [apiKey, setApiKey] = createSignal("");
  const [clearKey, setClearKey] = createSignal(false);
  const [saving, setSaving] = createSignal(false);
  const [saveError, setSaveError] = createSignal<string | null>(null);
  let generation = 0;

  // The stored configuration of this section's scope. The Space always has
  // one; a Personal scope without its own record reads as the default.
  const stored = (): WebSearchConfigView => {
    const current = view();
    if (current === null) return EMPTY_CONFIG;
    return props.scope === "personal" ? (current.personal ?? EMPTY_CONFIG) : current.space;
  };
  const editable = () => {
    const current = view();
    if (current === null) return false;
    return props.scope === "personal" ? current.can_edit_personal : current.can_edit_space;
  };
  const hasSavedKey = () => stored().has_api_key;

  // A draft reset reads the scope's stored value, so reopening the fold shows
  // what is saved instead of an abandoned edit.
  function resetDraft(current: WebSearchSettingsView | null) {
    const config =
      current === null
        ? EMPTY_CONFIG
        : props.scope === "personal"
          ? (current.personal ?? EMPTY_CONFIG)
          : current.space;
    setMode(config.mode);
    setProvider(draftProvider(config.provider));
    setApiKey("");
    setClearKey(false);
    setSaveError(null);
  }

  async function load() {
    const commands = props.commands;
    if (!commands) return;
    const current = ++generation;
    setStatus("loading");
    try {
      const answer = await commands.command("web_search_get");
      if (current !== generation) return;
      setView(answer);
      resetDraft(answer);
      setStatus("ready");
    } catch {
      if (current !== generation) return;
      setStatus("error");
    }
  }

  // A section shown for the first time reads its configuration once. The
  // scope components unmount when the reader leaves Models or switches scope,
  // so this is also the refresh after a return.
  let loaded = false;
  createEffect(
    () => props.shown,
    (shown) => {
      if (!shown || loaded) return;
      loaded = true;
      void load();
    },
  );
  onCleanup(() => {
    generation += 1;
  });

  function toggle(next: boolean) {
    setOpen(next);
    if (next) resetDraft(view());
  }

  const summary = createMemo(() => {
    if (view() === null) {
      return status() === "error" ? t("settings.webSearch.unavailable") : t("common.loading");
    }
    return configSummary(stored());
  });

  // The configuration Runs the reader starts here actually use; it differs
  // when a Personal choice overrides this Space, or the Deployment supplies
  // the search. The fold names it instead of silently showing another value.
  const effectiveLine = () => {
    const current = view();
    return current === null ? null : configSummary(current.effective);
  };
  const effectiveDiffers = () => {
    const current = view();
    if (current === null) return false;
    const effective = current.effective;
    const own = stored();
    return (
      effective.mode !== own.mode ||
      effective.provider !== own.provider ||
      effective.has_api_key !== own.has_api_key
    );
  };

  const providerHint = () =>
    provider() === "deepseek"
      ? t("settings.webSearch.provider.deepseek.hint")
      : t("settings.webSearch.provider.auto.hint");

  const keyHint = () => {
    if (clearKey()) return t("settings.webSearch.key.hint.clear");
    return hasSavedKey()
      ? t("settings.webSearch.key.hint.saved")
      : t("settings.webSearch.key.hint.none");
  };

  async function save() {
    const commands = props.commands;
    if (!commands || saving() || !editable()) return;
    const current = ++generation;
    const key = apiKey().trim();
    const clear = clearKey() && key === "";
    const args = {
      config: { mode: mode(), provider: provider() },
      clear_api_key: clear,
      ...(key === "" ? {} : { api_key: key }),
    } satisfies CommandArgs<"space_web_search_set">;
    setSaving(true);
    setSaveError(null);
    props.onNote(null);
    try {
      const answer =
        props.scope === "personal"
          ? await commands.command("personal_web_search_set", args)
          : await commands.command("space_web_search_set", args);
      if (current !== generation) return;
      setView(answer);
      resetDraft(answer);
      setOpen(false);
      props.onNote("settings.webSearch.saved");
    } catch (error) {
      if (current !== generation) return;
      setSaveError(messageFor(error));
    } finally {
      if (current === generation) setSaving(false);
    }
  }

  // Nothing to offer when the embedding surface has no command channel.
  if (props.commands === undefined) return null;

  return (
    <div class="settings-group web-search">
      <Disclosure
        class="settings-fold web-search__fold"
        summaryClass="settings-fold__summary"
        open={open()}
        onToggle={toggle}
        summary={
          <>
            <span class="settings-fold__text">
              <span class="settings-fold__label">{t("settings.webSearch.title")}</span>
            </span>
            <span class="settings-fold__value" data-web-search-summary={props.scope}>
              {summary()}
            </span>
          </>
        }
      >
        <Show when={open()}>
          <div class="web-search__body">
            <p class="field__hint">{t("settings.webSearch.intro")}</p>
            <Show when={status() === "loading" && view() === null}>
              <LoadingState class="rows__empty" label={t("common.loading")} />
            </Show>
            <Show when={status() === "error"}>
              <Banner
                tone="error"
                retryLabel={t("common.retry")}
                retryDisabled={status() === "loading"}
                onRetry={() => void load()}
              >
                {t("settings.webSearch.loadFailed")}
              </Banner>
            </Show>
            <Show when={view()}>
              {(settings) => (
                <Show
                  when={editable()}
                  fallback={
                    <div class="web-search__readonly">
                      <DetailRow
                        label={t("settings.webSearch.title")}
                        note={effectiveLine() ?? undefined}
                      >
                        <span class="web-search__value">{summary()}</span>
                      </DetailRow>
                      <p class="panel__note">
                        {props.scope === "personal" && settings().personal === undefined
                          ? t("settings.webSearch.personalUnavailable")
                          : t("settings.webSearch.readOnly")}
                      </p>
                    </div>
                  }
                >
                  <Show when={effectiveDiffers()}>
                    <p class="field__hint" role="note">
                      {t("settings.webSearch.effectiveDiffers", {
                        value: effectiveLine() ?? "",
                      })}
                    </p>
                  </Show>
                  <Field label={t("settings.webSearch.mode")}>
                    <div
                      class="rows web-search__choices"
                      role="radiogroup"
                      aria-label={t("settings.webSearch.mode")}
                    >
                      <For each={MODE_ORDER}>
                        {(choice) => (
                          <Radio
                            class="row settings-choice"
                            name={`web_search_mode_${props.scope}`}
                            value={choice}
                            checked={mode() === choice}
                            disabled={saving()}
                            onChange={() => setMode(choice)}
                          >
                            <span class="settings-choice__icon">
                              <Icon name={MODE_ICON[choice]} size="sm" />
                            </span>
                            <span class="row__text">
                              <span class="row__name">{t(MODE_LABEL[choice])}</span>
                              <span class="row__meta">{t(MODE_HINT[choice])}</span>
                            </span>
                          </Radio>
                        )}
                      </For>
                    </div>
                  </Field>
                  <Show when={mode() !== "off"}>
                    <Field label={t("settings.webSearch.provider")} hint={providerHint()}>
                      <SegmentedControl<WebSearchProviderKind>
                        label={t("settings.webSearch.provider")}
                        value={provider()}
                        disabled={saving()}
                        items={PROVIDER_CHOICES.map((choice) => ({
                          value: choice,
                          label:
                            PROVIDER_LABEL[choice] === undefined
                              ? choice
                              : t(PROVIDER_LABEL[choice]),
                        }))}
                        onChange={(choice) => setProvider(choice)}
                      />
                    </Field>
                    <p class="field__hint">{t("settings.webSearch.provider.later")}</p>
                    <Show when={provider() === "deepseek"}>
                      <Field label={t("settings.webSearch.key")} hint={keyHint()}>
                        <PasswordInput
                          name="web_search_api_key"
                          value={apiKey()}
                          placeholder={t("settings.webSearch.key.placeholder")}
                          showLabel={t("common.showSecret")}
                          hideLabel={t("common.hideSecret")}
                          autocomplete="off"
                          spellcheck={false}
                          disabled={saving() || clearKey()}
                          onInput={(event) => {
                            setApiKey(event.currentTarget.value);
                            if (clearKey()) setClearKey(false);
                          }}
                        />
                      </Field>
                      <Show when={hasSavedKey()}>
                        <Checkbox
                          class="web-search__clear"
                          checked={clearKey()}
                          disabled={saving()}
                          onChange={(checked) => {
                            setClearKey(checked);
                            if (checked) setApiKey("");
                          }}
                        >
                          {t("settings.webSearch.key.clear")}
                        </Checkbox>
                      </Show>
                    </Show>
                  </Show>
                  <Show when={saveError()}>{(why) => <Banner tone="error">{why()}</Banner>}</Show>
                  <div class="web-search__actions">
                    <Button
                      variant="primary"
                      size="sm"
                      loading={saving()}
                      disabled={saving()}
                      onClick={() => void save()}
                    >
                      {t("settings.webSearch.save")}
                    </Button>
                  </div>
                </Show>
              )}
            </Show>
          </div>
        </Show>
      </Disclosure>
    </div>
  );
}
