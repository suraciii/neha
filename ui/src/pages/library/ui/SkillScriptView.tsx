import { createSignal, Show } from "solid-js";
import type { SkillDetailScript } from "@/shared/api";
import { t } from "@/shared/i18n";

export interface SkillScriptViewProps {
  skill: string;
  script: SkillDetailScript;
  onLoad: (skill: string, script: string) => Promise<string>;
}

// One read-only script row. The parent For keeps this component mounted while
// its content arrives, so loading replaces the row's contents without losing
// the row's identity; focus moves to the revealed text.
export default function SkillScriptView(props: SkillScriptViewProps) {
  const [content, setContent] = createSignal(props.script.content);
  const [loading, setLoading] = createSignal(false);
  const [failed, setFailed] = createSignal(false);
  let textField: HTMLPreElement | undefined;
  let alertField: HTMLParagraphElement | undefined;

  async function load() {
    if (loading()) return;
    setLoading(true);
    setFailed(false);
    try {
      setContent(await props.onLoad(props.skill, props.script.name));
      queueMicrotask(() => textField?.focus());
    } catch {
      setFailed(true);
      queueMicrotask(() => alertField?.focus());
    } finally {
      setLoading(false);
    }
  }

  return (
    <div class="package-detail__script" data-script-name={props.script.name}>
      <h4 class="mono">{props.script.name}</h4>
      <Show
        when={content() !== undefined}
        fallback={
          <button
            class="btn btn--quiet"
            type="button"
            aria-label={t("plugins.skills.loadScriptNamed", { name: props.script.name })}
            disabled={loading()}
            onClick={() => void load()}
          >
            {loading() ? t("plugins.skills.loadingScript") : t("plugins.skills.loadScript")}
          </button>
        }
      >
        <pre
          class="mono"
          tabindex={-1}
          ref={(field) => {
            textField = field;
          }}
        >
          {content()}
        </pre>
      </Show>
      <Show when={failed()}>
        <p
          class="banner banner--error"
          role="alert"
          tabindex={-1}
          ref={(field) => {
            alertField = field;
          }}
        >
          {t("plugins.skills.scriptLoadFailed")}
        </p>
      </Show>
    </div>
  );
}
