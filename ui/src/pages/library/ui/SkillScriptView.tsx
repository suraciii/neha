import { createSignal, Show } from "solid-js";
import type { SkillDetailScript } from "@/shared/api";
import { t } from "@/shared/i18n";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import CodeBlock from "@/shared/ui/CodeBlock";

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
  let root: HTMLDivElement | undefined;
  let alertField: HTMLDivElement | undefined;

  async function load() {
    if (loading()) return;
    setLoading(true);
    setFailed(false);
    try {
      setContent(await props.onLoad(props.skill, props.script.name));
      queueMicrotask(() => root?.querySelector<HTMLElement>("pre")?.focus());
    } catch {
      setFailed(true);
      queueMicrotask(() => alertField?.focus());
    } finally {
      setLoading(false);
    }
  }

  return (
    <div
      class="package-detail__script"
      data-script-name={props.script.name}
      ref={(element) => {
        root = element;
      }}
    >
      <h4 class="mono">{props.script.name}</h4>
      <Show
        when={content() !== undefined}
        fallback={
          <Button
            variant="quiet"
            ariaLabel={t("plugins.skills.loadScriptNamed", { name: props.script.name })}
            disabled={loading()}
            onClick={() => void load()}
          >
            {loading() ? t("plugins.skills.loadingScript") : t("plugins.skills.loadScript")}
          </Button>
        }
      >
        <CodeBlock
          wrap
          code={content() ?? ""}
          copyLabel={t("chat.markdown.copyCode")}
          copiedLabel={t("chat.markdown.copied")}
          failedLabel={t("chat.markdown.copyFailed")}
        />
      </Show>
      <Show when={failed()}>
        <Banner
          tone="error"
          role="alert"
          tabIndex={-1}
          ref={(field) => {
            alertField = field;
          }}
        >
          {t("plugins.skills.scriptLoadFailed")}
        </Banner>
      </Show>
    </div>
  );
}
