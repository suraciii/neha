import { createEffect, createSignal, onSettled, Show } from "solid-js";
import {
  desktopErrorMessage,
  launcherBridge,
  type RemoteAccessView,
  type RemoteLoginOutcome,
  type SpaceEntry,
  spacesBridge,
  validSpaceUrl,
} from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { watchSystemTheme } from "@/shared/lib/interaction";
import Banner from "@/shared/ui/Banner";
import Brand from "@/shared/ui/Brand";
import Button from "@/shared/ui/Button";
import { Field, Input } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import PageHeader from "@/shared/ui/PageHeader";
import { DesktopUpdateFooter, SpaceList } from "@/widgets/space-switcher";
import "./DesktopLauncher.css";
import DesktopPowerSection from "./DesktopPowerSection";
import RemoteAccessSection from "./RemoteAccessSection";
import WelcomeDie from "./WelcomeDie";
// The desktop entry bundle writes raw primitive classes on its own markup and
// through SpaceList, so it loads the co-located primitive sheets directly.
import "@/shared/ui/Banner/Banner.css";
import "@/shared/ui/Field/Field.css";

function hostLabel(origin: string): string {
  try {
    return new URL(origin).host;
  } catch {
    return origin;
  }
}

// The launcher a `neha:` window shows before a Space is on screen:
// - First run: start here, or open the address form for an existing Space.
// - Returning run (Spaces saved): the Space list, an inline Add a Space form,
//   and a single quiet row opening the dedicated Remote Access view when a
//   Local Space exists.
// - Remote Access view (`?remote-access=1` or from the summary row): focused
//   configuration with progressive disclosure.
export default function DesktopLauncher() {
  const launcher = launcherBridge();
  const list = spacesBridge();

  const [spaces, setSpaces] = createSignal<SpaceEntry[]>([]);
  const [loaded, setLoaded] = createSignal(false);
  const [listError, setListError] = createSignal<string | null>(null);
  const [opening, setOpening] = createSignal<string | null>(null);

  const [adding, setAdding] = createSignal(false);
  const [remoteUrl, setRemoteUrl] = createSignal("");
  const [connecting, setConnecting] = createSignal(false);
  const [addError, setAddError] = createSignal<string | null>(null);
  // A remote Space that needs a sign-in finishes it in the system browser;
  // the launcher keeps the page that started it on screen while it waits.
  const [waiting, setWaiting] = createSignal<{ host: string } | null>(null);
  // One browser sign-in at a time: an older wait must not clear a newer one.
  let waitGeneration = 0;

  const [starting, setStarting] = createSignal(false);
  const [localError, setLocalError] = createSignal<string | null>(null);

  const remoteAccessHighlighted = () =>
    new URLSearchParams(location.search).get("remote-access") === "1";
  // The Space the shell opened Remote Access from, so Back can return there.
  const returnSpaceKey = (() => {
    const key = new URLSearchParams(location.search).get("return");
    return key === null || key.trim() === "" ? null : key;
  })();
  const hasRemoteAccessBridge = () =>
    launcher?.remoteAccess !== undefined && launcher?.setRemoteAccess !== undefined;

  const [remoteViewOpen, setRemoteViewOpen] = createSignal(
    remoteAccessHighlighted() && hasRemoteAccessBridge(),
  );
  const [remoteSummary, setRemoteSummary] = createSignal<RemoteAccessView | null>(null);

  let addButton: HTMLButtonElement | undefined;
  let addressField: HTMLInputElement | undefined;
  let cancelWaitButton: HTMLButtonElement | undefined;
  let remoteNavRow: HTMLButtonElement | undefined;
  let welcomeTitle: HTMLHeadingElement | undefined;

  const available = () => launcher !== null || list !== null;
  const hasLocal = () => spaces().some((entry) => entry.kind === "local");
  const isFirstRun = () => available() && loaded() && listError() === null && spaces().length === 0;
  const busy = () => starting() || connecting() || waiting() !== null || opening() !== null;

  const remoteSummaryHost = () => {
    const summary = remoteSummary();
    if (!summary?.enabled) return "";
    const trimmed =
      summary.mode === "relay" ? summary.relayUrl.trim() : summary.externalOrigin.trim();
    return trimmed ? hostLabel(trimmed) : "";
  };
  const remoteSummaryStatus = () => {
    const summary = remoteSummary();
    if (!summary) return t("desktop.remoteAccess.statusOff");
    if (summary.enabled) return remoteSummaryHost() || t("desktop.remoteAccess.statusOn");
    // Direct access is on by default, so the quiet row says so while web and
    // relay access stay off; a shell that omits the field reads as on.
    return summary.direct === false
      ? t("desktop.remoteAccess.statusOff")
      : t("desktop.remoteAccess.statusDirect");
  };
  const remoteSummaryOn = () => {
    const summary = remoteSummary();
    return summary !== null && (summary.enabled === true || summary.direct !== false);
  };

  async function loadRemoteSummary() {
    if (!launcher?.remoteAccess) return;
    try {
      setRemoteSummary(await launcher.remoteAccess());
    } catch {
      // Leave the summary row showing the quiet default if the shell cannot read it yet.
    }
  }

  async function load() {
    if (!list) {
      setLoaded(true);
      return;
    }
    setListError(null);
    try {
      const answer = await list.list();
      setSpaces(answer.spaces);
      if (answer.spaces.some((entry) => entry.kind === "local")) {
        void loadRemoteSummary();
      }
    } catch {
      setListError(t("spaces.list.failed"));
    } finally {
      setLoaded(true);
    }
  }

  onSettled(() => {
    const stopTheme = watchSystemTheme();
    const stopChanges = list?.onChanged(() => {
      void load();
    });
    // The native menu and tray change Remote Access even while this chooser is
    // the visible view, so its summary row follows every broadcast directly.
    const stopRemote = launcher?.onRemoteAccessChanged?.((next) => setRemoteSummary(next));
    void load();
    return () => {
      stopTheme();
      stopChanges?.();
      stopRemote?.();
    };
  });

  createEffect(
    () => adding(),
    (open, previous) => {
      if (!open && previous) queueMicrotask(() => addButton?.focus());
    },
  );

  createEffect(
    () => waiting() !== null,
    (isWaiting) => {
      // The submit button the person just used leaves the screen; the one
      // control that still acts must take the focus.
      if (isWaiting) queueMicrotask(() => cancelWaitButton?.focus());
    },
  );

  function chooseLocal() {
    if (!launcher || hasLocal() || busy()) return;
    setLocalError(null);
    setStarting(true);
    void launcher
      .chooseLocal()
      .then((result) => {
        if (!result.ok) setLocalError(t("desktop.error.local"));
      })
      .catch(() => setLocalError(t("desktop.error.local")))
      .finally(() => setStarting(false));
  }

  async function openSpace(entry: SpaceEntry) {
    if (!list || opening() !== null) return;
    setListError(null);
    setOpening(entry.key);
    try {
      await list.open(entry.key);
    } catch {
      setListError(t("spaces.open.failed"));
    } finally {
      setOpening(null);
    }
  }

  function startAdd() {
    setLocalError(null);
    setAddError(null);
    setAdding(true);
  }

  function cancelAdd() {
    if (waiting()) void cancelWaiting();
    setRemoteUrl("");
    setAddError(null);
    setAdding(false);
  }

  async function connect(event: SubmitEvent) {
    event.preventDefault();
    if (busy() || (!launcher && !list)) return;
    const value = remoteUrl().trim();
    if (!validSpaceUrl(value)) {
      setAddError(t("spaces.add.invalid"));
      return;
    }
    setAddError(null);
    setConnecting(true);
    try {
      const result = launcher ? await launcher.connectRemote(value) : await list?.add(value);
      if (result === undefined || !result.ok) {
        if (result?.waiting === true) {
          setWaiting({ host: result.host ?? "" });
          const generation = ++waitGeneration;
          void watchRemoteLogin(generation);
          return;
        }
        setAddError(desktopErrorMessage(result, "spaces.add.failed"));
        return;
      }
      setRemoteUrl("");
      setAdding(false);
      await load();
    } catch {
      setAddError(t("spaces.add.failed"));
    } finally {
      setConnecting(false);
    }
  }

  /** Follows one browser approval until it lands, is refused, or is stopped. */
  async function watchRemoteLogin(generation: number) {
    const bridge = launcher;
    if (!bridge?.waitRemoteLogin) return;
    let outcome: RemoteLoginOutcome | undefined;
    try {
      outcome = await bridge.waitRemoteLogin();
    } catch {
      outcome = { status: "failed" };
    }
    // An approval replaces this page with the Space; nothing is left to show.
    if (outcome?.status === "approved") return;
    if (generation !== waitGeneration) return;
    setWaiting(null);
    if (outcome?.status === "cancelled" || outcome?.status === "idle") return;
    setAddError(
      outcome?.status === "expired"
        ? t("spaces.add.expired")
        : outcome?.status === "denied"
          ? t("spaces.add.denied")
          : t("spaces.add.failed"),
    );
    queueMicrotask(() => addressField?.focus());
  }

  async function cancelWaiting() {
    waitGeneration += 1;
    setWaiting(null);
    setAddError(null);
    try {
      await launcher?.cancelRemoteLogin?.();
    } catch {
      // The request expires on its own even when the shell cannot be told.
    }
    queueMicrotask(() => addressField?.focus());
  }

  function leaveRemoteView() {
    setRemoteViewOpen(false);
    if (remoteAccessHighlighted()) {
      history.replaceState({}, "", location.pathname);
    }
    queueMicrotask(() => {
      if (remoteNavRow?.isConnected) remoteNavRow.focus();
      else if (welcomeTitle?.isConnected) welcomeTitle.focus();
    });
  }

  function closeRemoteView() {
    if (returnSpaceKey === null || !list) {
      leaveRemoteView();
      return;
    }
    // The shell switches to the Space that opened Remote Access, so keep this
    // view on screen while it does instead of flashing the chooser. A Space
    // that can no longer open falls back to the chooser.
    void list.open(returnSpaceKey).catch(() => leaveRemoteView());
  }

  function AddressForm(props: { welcome?: boolean }) {
    const canGoBack = props.welcome && launcher !== null;
    let input!: HTMLInputElement;
    onSettled(() => {
      input.focus();
      if (!canGoBack) return;
      // Connecting disables the submit button and can leave focus on the page.
      function onEscape(event: KeyboardEvent) {
        if (event.key !== "Escape" || event.defaultPrevented || event.isComposing) return;
        if (event.target instanceof HTMLSelectElement) return;
        event.preventDefault();
        // A browser sign-in is the one busy state the person can still leave:
        // Escape stops waiting without losing the address they entered.
        if (waiting()) {
          void cancelWaiting();
          return;
        }
        if (busy()) return;
        cancelAdd();
      }
      document.addEventListener("keydown", onEscape);
      return () => document.removeEventListener("keydown", onEscape);
    });

    function editAddress(value: string) {
      setRemoteUrl(value);
      setAddError(null);
    }

    return (
      <form
        class="form desktop__add-form"
        aria-busy={waiting() !== null ? "true" : undefined}
        onSubmit={(event) => void connect(event)}
      >
        <Field
          label={props.welcome ? t("desktop.remote.url") : t("spaces.add.url")}
          error={addError() ?? undefined}
        >
          <div class="desktop__remote">
            <Icon name="link" size="sm" />
            <Input
              ref={(element) => {
                input = element;
                addressField = element;
              }}
              name="space_url"
              inputmode="url"
              autocomplete="off"
              autocapitalize="off"
              spellcheck={false}
              placeholder={t("spaces.add.placeholder")}
              value={remoteUrl()}
              readonly={connecting() || waiting() !== null}
              onInput={(event) => editAddress(event.currentTarget.value)}
            />
            <Show when={props.welcome && remoteUrl() && !connecting() && !waiting()}>
              <IconButton
                class="desktop__clear"
                icon="x"
                shape="circle"
                label={t("desktop.remote.clear")}
                onClick={() => {
                  editAddress("");
                  input.focus();
                }}
              />
            </Show>
          </div>
        </Field>
        <Show when={waiting()}>
          <p class="desktop__waiting" role="status">
            {t("spaces.add.waiting")}
          </p>
          <Show when={(waiting()?.host ?? "") !== ""}>
            <p class="desktop__waiting-host">{waiting()?.host}</p>
          </Show>
          <p class="desktop__waiting-hint">{t("spaces.add.waitingHint")}</p>
        </Show>
        <div class="desktop__add-actions">
          <Show
            when={waiting()}
            fallback={
              <>
                <Show when={!props.welcome}>
                  <Button variant="quiet" type="button" disabled={busy()} onClick={cancelAdd}>
                    {t("common.cancel")}
                  </Button>
                </Show>
                <Show when={canGoBack}>
                  <Button variant="quiet" type="button" disabled={busy()} onClick={cancelAdd}>
                    {t("common.back")}
                  </Button>
                </Show>
                <Button variant="primary" type="submit" disabled={busy() || !remoteUrl().trim()}>
                  {connecting() ? t("spaces.add.connecting") : t("spaces.add.connect")}
                </Button>
              </>
            }
          >
            <Button
              ref={(element) => {
                cancelWaitButton = element;
              }}
              variant="quiet"
              type="button"
              onClick={() => void cancelWaiting()}
            >
              {t("common.cancel")}
            </Button>
          </Show>
        </div>
      </form>
    );
  }

  function Welcome() {
    const showAddress = () => adding() || !launcher;
    return (
      <div class={`launcher__stage${showAddress() ? " launcher__stage--address" : ""}`}>
        <WelcomeDie active={!showAddress() && !busy()} />
        <h1 ref={welcomeTitle} tabindex="-1" class="launcher__welcome-title">
          {showAddress() ? t("desktop.remote.title") : t("desktop.welcome.title")}
        </h1>
        <Show when={!showAddress()} fallback={<AddressForm welcome />}>
          <div class="launcher__choices">
            <Show when={localError()}>
              <Banner tone="error">{localError()}</Banner>
            </Show>
            <Button
              variant="primary"
              wide
              class="desktop__choice"
              icon="monitor"
              type="button"
              disabled={busy()}
              onClick={chooseLocal}
            >
              {starting() ? t("desktop.starting") : t("desktop.local.start")}
            </Button>
            <Button
              ref={(element) => {
                addButton = element;
              }}
              variant="ghost"
              iconEnd="chevron-right"
              type="button"
              disabled={busy()}
              onClick={startAdd}
            >
              {t("desktop.remote.title")}
            </Button>
          </div>
        </Show>
      </div>
    );
  }

  return (
    <div class="launcher">
      <PageHeader
        class="launcher__head"
        measure="full"
        start={
          <Brand wordmarkOnly={isFirstRun() && !(remoteViewOpen() && hasRemoteAccessBridge())} />
        }
        actions={<LocaleSwitch />}
      />

      <section class="launcher__body">
        <Show
          when={available()}
          fallback={
            <div class="launcher__card desktop__card">
              <h2>{t("desktop.spaces.title")}</h2>
              <Banner tone="info" class="desktop__unavailable">
                {t("desktop.unavailable")}
              </Banner>
            </div>
          }
        >
          <Show
            when={remoteViewOpen() && hasRemoteAccessBridge() ? launcher : null}
            fallback={
              <Show when={loaded()}>
                <Show
                  when={isFirstRun()}
                  fallback={
                    <div class="launcher__card desktop__card">
                      <h2>{t("desktop.spaces.title")}</h2>

                      <Show when={list}>
                        <Show when={spaces().length > 0}>
                          <SpaceList
                            spaces={spaces()}
                            variant="full"
                            busy={opening()}
                            onOpen={(entry) => void openSpace(entry)}
                          />
                        </Show>

                        <Show when={listError()}>
                          <Banner tone="error" class="desktop__list-error">
                            {listError()}
                          </Banner>
                        </Show>

                        <Show
                          when={adding()}
                          fallback={
                            <div class="desktop__actions">
                              <Button
                                ref={(element) => {
                                  addButton = element;
                                }}
                                variant="quiet"
                                wide
                                class="desktop__add"
                                icon="plus"
                                type="button"
                                disabled={busy()}
                                onClick={startAdd}
                              >
                                {t("spaces.add.button")}
                              </Button>
                              <Show when={launcher && !hasLocal()}>
                                <Button
                                  variant="quiet"
                                  wide
                                  class="desktop__choice"
                                  icon="monitor"
                                  type="button"
                                  disabled={busy()}
                                  onClick={chooseLocal}
                                >
                                  {starting() ? t("desktop.starting") : t("desktop.local.start")}
                                </Button>
                              </Show>
                            </div>
                          }
                        >
                          <AddressForm />
                        </Show>
                      </Show>

                      <Show when={localError()}>
                        <Banner tone="error" class="desktop__local-error">
                          {localError()}
                        </Banner>
                      </Show>

                      <Show
                        when={
                          launcher &&
                          typeof launcher.desktopPower === "function" &&
                          typeof launcher.setDesktopPower === "function"
                            ? launcher
                            : null
                        }
                      >
                        {(bridge) => <DesktopPowerSection launcher={bridge()} />}
                      </Show>

                      <Show when={launcher && hasLocal() && hasRemoteAccessBridge()}>
                        <div class="desktop__settings-strip">
                          <Button
                            ref={(element) => {
                              remoteNavRow = element;
                            }}
                            variant="ghost"
                            class="desktop__nav-row"
                            type="button"
                            onClick={() => setRemoteViewOpen(true)}
                          >
                            <span class="desktop__nav-label">
                              <Icon name="globe" size="sm" />
                              <span>{t("desktop.remoteAccess.title")}</span>
                            </span>
                            <span class="desktop__nav-meta">
                              <span
                                class={`desktop__nav-status${remoteSummaryOn() ? " desktop__nav-status--on" : ""}${remoteSummaryHost() ? " desktop__nav-status--host" : ""}`}
                              >
                                {remoteSummaryStatus()}
                              </span>
                              <Icon name="chevron-right" size="sm" />
                            </span>
                          </Button>
                        </div>
                      </Show>

                      <DesktopUpdateFooter />
                    </div>
                  }
                >
                  <Welcome />
                </Show>
              </Show>
            }
          >
            {(bridge) => (
              <div class="launcher__card desktop__card desktop__card--remote">
                <RemoteAccessSection
                  launcher={bridge()}
                  highlighted={remoteAccessHighlighted()}
                  onBack={closeRemoteView}
                  onStatusChange={setRemoteSummary}
                />
              </div>
            )}
          </Show>
        </Show>
      </section>
    </div>
  );
}
