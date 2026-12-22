// The source list a web search or page read left behind: one quiet line per
// http(s) source, with its title opening in a new tab through the client's
// external link rule. A source the rule refuses stays readable as plain text;
// a non-http(s) URL never reaches this list.

import { For, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { clippedText, oneLine } from "@/shared/lib/chat";
import { safeWebSource, WEB_SOURCE_URL_CHARS, webSourceHref } from "@/shared/lib/tools";
import Icon from "@/shared/ui/Icon";
import "./WebSources.css";

// The one source shape this shared primitive reads. It stays structural so the
// UI layer never imports the wire's domain types; a `WebSource` from the API
// is accepted as-is.
export interface WebSourceView {
  title: string;
  url: string;
  snippet?: string;
}

export interface WebSourcesProps {
  sources: readonly WebSourceView[];
  // Show the page's own URL and excerpt under its title, for the run details.
  detail?: boolean;
  // The most sources listed; the rest are counted in one quiet line.
  limit?: number;
  class?: string;
}

// Every source passes the shared sanitizer again, so a caller's raw record can
// never slip a non-http(s) URL or an over-long title into the list.
function normalized(sources: readonly WebSourceView[]): WebSourceView[] {
  const list: WebSourceView[] = [];
  for (const source of sources) {
    const safe = safeWebSource(source);
    if (safe !== null) list.push(safe);
  }
  return list;
}

export default function WebSources(props: WebSourcesProps) {
  const visible = () => {
    const list = normalized(props.sources);
    const limit = props.limit === undefined ? list.length : Math.max(0, props.limit);
    return { items: list.slice(0, limit), hidden: Math.max(0, list.length - limit) };
  };
  return (
    <ul
      class={["web-sources", props.class ?? ""].filter((name) => name !== "").join(" ")}
      aria-label={t("chat.activity.sources")}
    >
      <For each={visible().items}>
        {(source) => {
          const href = () => webSourceHref(source.url);
          return (
            <li class="web-sources__item">
              <Show when={href()} fallback={<span class="web-sources__title">{source.title}</span>}>
                {(url) => (
                  <a
                    class="web-sources__link"
                    href={url()}
                    target="_blank"
                    rel="noopener noreferrer"
                  >
                    <span class="web-sources__title">{source.title}</span>
                    <Icon name="external" size="sm" class="web-sources__icon" />
                  </a>
                )}
              </Show>
              <Show when={props.detail}>
                <span class="web-sources__meta">
                  <span class="web-sources__url">
                    {clippedText(oneLine(source.url), WEB_SOURCE_URL_CHARS)}
                  </span>
                  <Show when={source.snippet}>
                    {(snippet) => <span class="web-sources__snippet">{snippet()}</span>}
                  </Show>
                </span>
              </Show>
            </li>
          );
        }}
      </For>
      <Show when={visible().hidden > 0}>
        <li class="web-sources__more">
          {t("chat.activity.sources.more", { count: visible().hidden })}
        </li>
      </Show>
    </ul>
  );
}
