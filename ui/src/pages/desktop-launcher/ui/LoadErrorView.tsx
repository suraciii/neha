import { createSignal, onSettled, Show } from "solid-js";
import { launcherBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { watchSystemTheme } from "@/shared/lib/interaction";
import Banner from "@/shared/ui/Banner";
import Brand from "@/shared/ui/Brand";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import PageHeader from "@/shared/ui/PageHeader";
import "./DesktopLauncher.css";
import "./LoadErrorView.css";

type Pending = "retry" | "launcher" | null;

/** Whether the trusted desktop entry must show the load-error page. */
export function loadErrorRequested(search: string): boolean {
  return new URLSearchParams(search).get("load-error") === "1";
}

// The trusted page a failed Space or deployment root falls back to. It names
// no failed address: the main process owns the target and retries it.
export default function LoadErrorView() {
  const bridge = launcherBridge();
  const [pending, setPending] = createSignal<Pending>(null);
  const [actionFailed, setActionFailed] = createSignal(false);
  let retryButton: HTMLButtonElement | undefined;

  onSettled(() => {
    const stopTheme = watchSystemTheme();
    queueMicrotask(() => retryButton?.focus());
    return () => stopTheme();
  });

  async function run(action: "retry" | "launcher") {
    if (pending() !== null) return;
    const call = action === "retry" ? bridge?.errorRetry : bridge?.errorOpenLauncher;
    if (!bridge || typeof call !== "function") {
      setActionFailed(true);
      return;
    }
    setActionFailed(false);
    setPending(action);
    try {
      const result = await call.call(bridge);
      if (result?.ok === false) setActionFailed(true);
    } catch {
      setActionFailed(true);
    } finally {
      setPending(null);
    }
  }

  return (
    <div class="launcher load-error">
      <PageHeader
        class="launcher__head"
        measure="full"
        start={<Brand wordmarkOnly />}
        actions={<LocaleSwitch />}
      />
      <section class="launcher__body">
        <main
          class="launcher__card desktop__card load-error__card"
          aria-labelledby="load-error-title"
        >
          <span class="load-error__mark" aria-hidden="true">
            <Icon name="alert" size="lg" />
          </span>
          <h1 id="load-error-title" class="load-error__title">
            {t("desktop.loadError.title")}
          </h1>
          <p class="load-error__message" role="alert">
            {t("desktop.loadError.message")}
          </p>
          <Show when={actionFailed()}>
            <Banner tone="error">{t("desktop.loadError.actionFailed")}</Banner>
          </Show>
          <div class="load-error__actions">
            <Button
              ref={(element) => {
                retryButton = element;
              }}
              variant="primary"
              loading={pending() === "retry"}
              disabled={pending() !== null}
              onClick={() => void run("retry")}
            >
              {t("desktop.loadError.retry")}
            </Button>
            <Button
              variant="quiet"
              loading={pending() === "launcher"}
              disabled={pending() !== null}
              onClick={() => void run("launcher")}
            >
              {t("desktop.loadError.switchSpace")}
            </Button>
          </div>
        </main>
      </section>
    </div>
  );
}
