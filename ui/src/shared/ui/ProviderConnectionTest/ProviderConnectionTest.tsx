import { createEffect, createSignal, Show } from "solid-js";
import type { ProviderTestResult } from "@/shared/api";
import { t } from "@/shared/i18n";
import "./ProviderConnectionTest.css";

// The sentence a connection test answers with. A failed test names the kind of
// refusal, so the form can say what to change; an unnamed failure keeps the
// Space's own message.
export function providerTestMessage(result: ProviderTestResult): string {
  if (!result.ok) {
    switch (result.error_kind) {
      case "auth":
        return t("settings.providers.test.error.auth");
      case "not_found":
        return t("settings.providers.test.error.not_found");
      case "network":
        return t("settings.providers.test.error.network");
      case "protocol":
        return t("settings.providers.test.error.protocol");
      default: {
        const message = result.message?.trim() ?? "";
        return message === "" ? t("settings.providers.test.error.generic") : message;
      }
    }
  }
  const success = t("settings.providers.test.success", { latency: result.latency_ms });
  if (result.model_count === undefined) return success;
  return `${success} ${t("settings.providers.test.models", { count: result.model_count })}`;
}

export function ProviderTestStatus(props: {
  result: ProviderTestResult | null;
  testing?: boolean;
}) {
  return (
    <Show when={!props.testing && props.result}>
      {(result) => (
        <p
          class={
            result().ok
              ? "provider-test__status provider-test__status--ok"
              : "provider-test__status field__error"
          }
          role={result().ok ? "status" : "alert"}
        >
          {providerTestMessage(result())}
        </p>
      )}
    </Show>
  );
}

// The one connection-test control a Provider form shows. The draft's reset
// key clears an answer that belonged to fields the reader has since changed.
export default function ProviderConnectionTest(props: {
  onTest: () => Promise<ProviderTestResult>;
  disabled?: boolean;
  resetKey?: string;
}) {
  const [testing, setTesting] = createSignal(false);
  const [result, setResult] = createSignal<ProviderTestResult | null>(null);
  let request = 0;

  createEffect(
    () => props.resetKey,
    () => {
      request += 1;
      setTesting(false);
      setResult(null);
    },
  );

  async function test() {
    if (props.disabled || testing()) return;
    const current = ++request;
    setTesting(true);
    setResult(null);
    const answer = await props.onTest();
    if (current !== request) return;
    setTesting(false);
    setResult(answer);
  }

  return (
    <div class="provider-test">
      <button
        class="btn btn--quiet"
        type="button"
        disabled={props.disabled || testing()}
        onClick={() => void test()}
      >
        {testing() ? t("settings.providers.testing") : t("settings.providers.test")}
      </button>
      <ProviderTestStatus testing={testing()} result={result()} />
    </div>
  );
}
