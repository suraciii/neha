import type { JSX } from "@solidjs/web";
import type {
  AlignType,
  FootnoteDefinition,
  LinkReference,
  ListItem as ListItemNode,
  Nodes,
  PhrasingContent,
  Root,
  Table,
  TableCell,
  TableRow,
} from "mdast";
import {
  type Accessor,
  createContext,
  createMemo,
  createSignal,
  For,
  Match,
  onCleanup,
  Show,
  Switch,
  useContext,
} from "solid-js";
import { t } from "@/shared/i18n";
import { externalLink } from "@/shared/lib/domain";
import Icon from "../Icon";
import { parseMarkdown } from "./parse";
import "./Markdown.css";

interface MarkdownProps {
  text: string;
}

const LinkDefinitions = createContext<Accessor<Map<string, string>>>(() => new Map());

/**
 * Renders a Bot Message's text as the supported GFM subset. The renderer walks
 * mdast directly: raw HTML, images, and every other unsupported node stay text
 * or disappear; no HTML string reaches the DOM.
 */
export default function Markdown(props: MarkdownProps) {
  const parsed = createMemo(() => parseMarkdown(props.text));
  const footnotes = createMemo(() => footnoteDefinitions(parsed()?.tree));
  return (
    <Switch>
      <Match when={!parsed()}>
        <p class="chat__text">{props.text}</p>
      </Match>
      <Match when={parsed()?.rich === false}>
        <p class="chat__text">{plainText(parsed()?.tree)}</p>
      </Match>
      <Match when={parsed()?.rich === true}>
        <div class="chat__text chat__text--markdown">
          <LinkDefinitions value={() => parsed()?.definitions ?? new Map()}>
            {renderBlocks(parsed()?.tree.children ?? [])}
            <Show when={footnotes().length > 0}>
              <div class="md-footnotes">
                <For each={footnotes()}>
                  {(definition) => (
                    <div class="md-footnote-item">
                      <span class="md-footnote">[{definition.label ?? definition.identifier}]</span>
                      {renderBlocks(definition.children)}
                    </div>
                  )}
                </For>
              </div>
            </Show>
          </LinkDefinitions>
        </div>
      </Match>
    </Switch>
  );
}

function renderBlocks(nodes: readonly Nodes[]): JSX.Element {
  return <For each={nodes}>{(node) => renderBlock(node)}</For>;
}

function renderBlock(node: Nodes): JSX.Element {
  switch (node.type) {
    case "paragraph":
      return <p class="md-p">{renderInline(node.children)}</p>;
    case "heading":
      return <Heading depth={node.depth}>{renderInline(node.children)}</Heading>;
    case "list":
      return (
        <List ordered={node.ordered === true} start={node.start}>
          {renderBlocks(node.children)}
        </List>
      );
    case "listItem":
      return (
        <ListItemBlock checked={node.checked} label={listItemLabel(node)}>
          {renderBlocks(node.children)}
        </ListItemBlock>
      );
    case "blockquote":
      return <blockquote class="md-quote">{renderBlocks(node.children)}</blockquote>;
    case "thematicBreak":
      return <hr class="md-hr" />;
    case "code":
      return <CodeBlock code={node.value} lang={node.lang} />;
    case "table":
      return <TableBlock table={node} />;
    case "html":
      return <span class="md-raw">{node.value}</span>;
    case "text":
      return <Text value={node.value} />;
    case "inlineCode":
      return <code class="md-inline-code">{node.value}</code>;
    case "strong":
      return <strong>{renderInline(node.children)}</strong>;
    case "emphasis":
      return <em>{renderInline(node.children)}</em>;
    case "delete":
      return <del>{renderInline(node.children)}</del>;
    case "link":
      return <MarkdownLink url={node.url}>{renderInline(node.children)}</MarkdownLink>;
    case "break":
      return <br />;
    case "image":
      return <span class="md-image-alt">{node.alt || t("chat.markdown.image")}</span>;
    case "imageReference":
      return <span class="md-image-alt">{node.alt || t("chat.markdown.image")}</span>;
    case "linkReference":
      return <LinkReferenceBlock node={node}>{renderInline(node.children)}</LinkReferenceBlock>;
    case "definition":
    case "footnoteDefinition":
      return null;
    case "footnoteReference":
      return <span class="md-footnote">[{node.label}]</span>;
    default:
      return "children" in node ? renderBlocks(node.children) : null;
  }
}

function renderInline(nodes: readonly PhrasingContent[]): JSX.Element {
  return <For each={nodes}>{(node) => renderBlock(node)}</For>;
}

function Text(props: { value: string }) {
  // A single newline is a chat line break. CommonMark would merge it into a
  // space, changing the plain-text behavior the composer already promises.
  const parts = () => props.value.split("\n");
  return (
    <For each={parts()}>
      {(part, index) => (
        <>
          <Show when={index() > 0}>
            <br />
          </Show>
          {part}
        </>
      )}
    </For>
  );
}

function plainText(tree: Root | undefined): string {
  const paragraph = tree?.children[0];
  if (paragraph?.type !== "paragraph") return "";
  return paragraph.children.map((child) => (child.type === "text" ? child.value : "")).join("");
}

function footnoteDefinitions(tree: Root | undefined): FootnoteDefinition[] {
  const found: FootnoteDefinition[] = [];
  const walk = (node: Nodes): void => {
    if (node.type === "footnoteDefinition") {
      found.push(node);
      return;
    }
    if ("children" in node) {
      for (const child of node.children) walk(child);
    }
  };
  for (const child of tree?.children ?? []) walk(child);
  return found;
}

function listItemLabel(node: ListItemNode): string {
  const first = node.children[0];
  return first ? textOf(first).trim() : "";
}

function textOf(node: Nodes): string {
  if (node.type === "text" || node.type === "inlineCode") return node.value;
  if ("children" in node) return node.children.map((child) => textOf(child)).join("");
  return "";
}

function Heading(props: { depth: number; children: JSX.Element }) {
  // The Chat title is the page's h1. A Message's own headings start at h2,
  // even when the model writes a single `#`, and never go below h6.
  const level = () => Math.min(Math.max(props.depth + 1, 2), 6);
  const className = () => `md-heading md-heading--${Math.min(props.depth, 4)}`;
  return (
    <Switch>
      <Match when={level() === 2}>
        <h2 class={className()}>{props.children}</h2>
      </Match>
      <Match when={level() === 3}>
        <h3 class={className()}>{props.children}</h3>
      </Match>
      <Match when={level() === 4}>
        <h4 class={className()}>{props.children}</h4>
      </Match>
      <Match when={level() === 5}>
        <h5 class={className()}>{props.children}</h5>
      </Match>
      <Match when={level() === 6}>
        <h6 class={className()}>{props.children}</h6>
      </Match>
    </Switch>
  );
}

function List(props: { ordered: boolean; start?: number | null; children: JSX.Element }) {
  return (
    <Switch>
      <Match when={props.ordered}>
        <ol class="md-list" start={props.start ?? undefined}>
          {props.children}
        </ol>
      </Match>
      <Match when={!props.ordered}>
        <ul class="md-list">{props.children}</ul>
      </Match>
    </Switch>
  );
}

function ListItemBlock(props: {
  checked: boolean | null | undefined;
  label: string;
  children: JSX.Element;
}) {
  const task = () => props.checked === true || props.checked === false;
  return (
    <li class={task() ? "md-li md-li--task" : "md-li"}>
      <Show when={task()}>
        <input
          class="md-task-box"
          type="checkbox"
          checked={props.checked === true}
          aria-label={props.label || t("chat.markdown.task")}
          disabled
          tabindex="-1"
        />
      </Show>
      {props.children}
    </li>
  );
}

function LinkReferenceBlock(props: { node: LinkReference; children: JSX.Element }) {
  const definitions = useContext(LinkDefinitions);
  const url = () => definitions().get(props.node.identifier.toUpperCase());
  return (
    <Show when={url()} fallback={<span>{props.children}</span>}>
      <MarkdownLink url={url() ?? ""}>{props.children}</MarkdownLink>
    </Show>
  );
}

function MarkdownLink(props: { url: string; children: JSX.Element }) {
  const href = () => externalLink(props.url);
  return (
    <Show when={href()} fallback={<span class="md-link-refused">{props.children}</span>}>
      <a href={href() ?? undefined} target="_blank" rel="noopener noreferrer">
        {props.children}
      </a>
    </Show>
  );
}

function TableBlock(props: { table: Table }) {
  const rows = createMemo(() => props.table.children);
  const align = createMemo(() => props.table.align);
  const head = createMemo(() => {
    const row = rows()[0];
    return row ? { row, align: align() } : null;
  });
  const body = createMemo(() =>
    rows()
      .slice(1)
      .map((row) => ({ row, align: align() })),
  );
  return (
    <section class="md-table" aria-label={t("chat.markdown.table")} tabindex="0">
      <table>
        <Show when={head()}>
          {(header) => <thead>{renderRow(header().row, header().align, true)}</thead>}
        </Show>
        <tbody>
          <For each={body()}>{(entry) => renderRow(entry.row, entry.align, false)}</For>
        </tbody>
      </table>
    </section>
  );
}

function renderRow(row: TableRow, align: Table["align"], header: boolean): JSX.Element {
  const cells = row.children.map((cell, index) => ({ cell, align: align?.[index] ?? null }));
  return (
    <tr>
      <For each={cells}>{(entry) => renderCell(entry.cell, entry.align, header)}</For>
    </tr>
  );
}

function renderCell(cell: TableCell, align: AlignType, header: boolean) {
  const className =
    align === "center" || align === "right" ? `md-cell md-cell--${align}` : "md-cell";
  return (
    <Switch>
      <Match when={header}>
        <th class={className} scope="col">
          {renderInline(cell.children)}
        </th>
      </Match>
      <Match when={!header}>
        <td class={className}>{renderInline(cell.children)}</td>
      </Match>
    </Switch>
  );
}

function CodeBlock(props: { code: string; lang?: string | null }) {
  const [state, setState] = createSignal<"idle" | "copied" | "failed">("idle");
  let codeRef: HTMLElement | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  onCleanup(() => {
    if (timer) clearTimeout(timer);
  });

  async function copy() {
    try {
      if (!navigator.clipboard?.writeText) throw new Error("clipboard unavailable");
      await navigator.clipboard.writeText(props.code);
      setState("copied");
    } catch {
      setState("failed");
      selectCode();
    }
    if (timer) clearTimeout(timer);
    timer = setTimeout(() => setState("idle"), 2000);
  }

  function selectCode() {
    if (!codeRef) return;
    try {
      const selection = window.getSelection();
      if (!selection) return;
      const range = document.createRange();
      range.selectNodeContents(codeRef);
      selection.removeAllRanges();
      selection.addRange(range);
    } catch {
      // A browser that exposes no Selection leaves the code for a manual copy.
    }
  }

  return (
    <div class="md-code">
      <div class="md-code__head">
        <span class="md-code__lang">{props.lang || t("chat.markdown.code")}</span>
        <button
          class="md-code__copy"
          type="button"
          data-state={state()}
          aria-label={
            state() === "copied"
              ? t("chat.markdown.copied")
              : state() === "failed"
                ? t("chat.markdown.copyFailed")
                : t("chat.markdown.copyCode")
          }
          onClick={() => void copy()}
        >
          <Icon
            name={state() === "copied" ? "check" : state() === "failed" ? "alert" : "copy"}
            size="sm"
          />
        </button>
        <span class="md-sr" role="status">
          {state() === "copied"
            ? t("chat.markdown.copied")
            : state() === "failed"
              ? t("chat.markdown.copyFailed")
              : ""}
        </span>
      </div>
      <pre tabindex="0">
        <code ref={codeRef}>{props.code}</code>
      </pre>
    </div>
  );
}
