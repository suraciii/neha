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
  Show,
  Switch,
  useContext,
} from "solid-js";
import { t } from "@/shared/i18n";
import {
  BARE_ENTITY_LIMIT,
  externalLink,
  parseEntityLink,
  parseSameOriginSpaceLink,
  spaceLinkOrigins,
  splitBareEntityIds,
  splitInlineEntityTokens,
} from "@/shared/lib/domain";
import Icon from "@/shared/ui/Icon";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import { collectBareEntityIds } from "./bareEntityIds";
import CodeBlock from "./CodeBlock";
import { BareEntityRef, EntityRefLink } from "./EntityRef";
import MermaidBlock, { type MarkdownDiagram } from "./MermaidBlock";
import { parseMarkdown } from "./parse";
import VegaChartBlock from "./VegaChartBlock";
import "./Markdown.css";

interface MarkdownProps {
  text: string;
  /** Minimum HTML heading level (`h2`..`h4`) for `#` headings; defaults to `2`. */
  headingBase?: 2 | 3 | 4;
  /** Opens a rendered diagram in the host's image viewer. */
  onExpandDiagram?: (diagram: MarkdownDiagram) => void;
}

const LinkDefinitions = createContext<Accessor<Map<string, string>>>(() => new Map());
const HeadingBase = createContext<Accessor<2 | 3 | 4>>(() => 2);
const BareEntityIds = createContext<Accessor<ReadonlySet<string>>>(() => new Set());
const DiagramExpand = createContext<Accessor<((diagram: MarkdownDiagram) => void) | undefined>>(
  () => undefined,
);

/**
 * Renders a Bot Message's text as the supported GFM subset. The renderer walks
 * mdast directly: raw HTML, images, and every other unsupported node stay text
 * or disappear; no HTML string reaches the DOM.
 */
export default function Markdown(props: MarkdownProps) {
  // A parent may re-run its expression while the text value is unchanged; this
  // boundary reparses and rebuilds only when the value itself moves.
  const text = createMemo(() => props.text);
  const parsed = createMemo(() => parseMarkdown(text()));
  const footnotes = createMemo(() => footnoteDefinitions(parsed()?.tree));
  const bareEntityIds = createMemo(() => collectBareEntityIds(parsed()?.tree));
  return (
    <BareEntityIds value={bareEntityIds}>
      <DiagramExpand value={() => props.onExpandDiagram}>
        <Switch>
          <Match when={!parsed()}>
            <p class="chat__text">{text()}</p>
          </Match>
          <Match when={parsed()?.rich === false}>
            <p class="chat__text">
              <PlainText value={plainText(parsed()?.tree)} />
            </p>
          </Match>
          <Match when={parsed()?.rich === true}>
            <div class="chat__text chat__text--markdown">
              <HeadingBase value={() => props.headingBase ?? 2}>
                <LinkDefinitions value={() => parsed()?.definitions ?? new Map()}>
                  {renderBlocks(parsed()?.tree.children ?? [])}
                  <Show when={footnotes().length > 0}>
                    <div class="md-footnotes">
                      <For each={footnotes()}>
                        {(definition) => (
                          <div class="md-footnote-item">
                            <span class="md-footnote">
                              [{definition.label ?? definition.identifier}]
                            </span>
                            {renderBlocks(definition.children)}
                          </div>
                        )}
                      </For>
                    </div>
                  </Show>
                </LinkDefinitions>
              </HeadingBase>
            </div>
          </Match>
        </Switch>
      </DiagramExpand>
    </BareEntityIds>
  );
}

function renderBlocks(nodes: readonly Nodes[]): JSX.Element {
  return <For each={nodes}>{(node) => renderBlock(node)}</For>;
}

function renderBlock(node: Nodes, allowEntityRefs = true): JSX.Element {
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
      return renderCodeBlock(node.value, node.lang);
    case "table":
      return <TableBlock table={node} />;
    case "html":
      return <span class="md-raw">{node.value}</span>;
    case "text":
      return <Text value={node.value} allowEntityRefs={allowEntityRefs} />;
    case "inlineCode":
      return <code class="md-inline-code">{node.value}</code>;
    case "strong":
      return <strong>{renderInline(node.children, allowEntityRefs)}</strong>;
    case "emphasis":
      return <em>{renderInline(node.children, allowEntityRefs)}</em>;
    case "delete":
      return <del>{renderInline(node.children, allowEntityRefs)}</del>;
    case "link":
      return (
        <MarkdownLink url={node.url} label={textOf(node)}>
          {renderInline(node.children, false)}
        </MarkdownLink>
      );
    case "break":
      return <br />;
    case "image":
      return <span class="md-image-alt">{node.alt || t("chat.markdown.image")}</span>;
    case "imageReference":
      return <span class="md-image-alt">{node.alt || t("chat.markdown.image")}</span>;
    case "linkReference":
      return (
        <LinkReferenceBlock node={node} label={textOf(node)}>
          {renderInline(node.children, false)}
        </LinkReferenceBlock>
      );
    case "definition":
    case "footnoteDefinition":
      return null;
    case "footnoteReference":
      return <span class="md-footnote">[{node.label}]</span>;
    default:
      return "children" in node ? renderBlocks(node.children) : null;
  }
}

function renderInline(nodes: readonly PhrasingContent[], allowEntityRefs = true): JSX.Element {
  return <For each={nodes}>{(node) => renderBlock(node, allowEntityRefs)}</For>;
}

function Text(props: { value: string; allowEntityRefs: boolean }) {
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
          <InlineText value={part} allowEntityRefs={props.allowEntityRefs} />
        </>
      )}
    </For>
  );
}

function InlineText(props: { value: string; allowEntityRefs: boolean }) {
  return (
    <Show when={props.allowEntityRefs} fallback={props.value}>
      <InlineProse value={props.value} />
    </Show>
  );
}

// A single-paragraph plain Message keeps its pre-wrap text path, including the
// original newlines; a bare entity candidate can still upgrade to a reference.
function PlainText(props: { value: string }) {
  return <InlineProse value={props.value} />;
}

function InlineProse(props: { value: string }) {
  const allowed = useContext(BareEntityIds);
  const segments = createMemo(() =>
    splitInlineEntityTokens(props.value, {
      allowedOrigins: spaceLinkOrigins(),
      bareLimit: 0,
      parseMarkdownSyntax: false,
    }),
  );
  return (
    <For each={segments()}>
      {(segment) => {
        if (segment.type === "code") {
          return <span class="md-inline-verbatim">{segment.value}</span>;
        }
        if (segment.type === "entityLink") {
          return (
            <EntityRefLink kind={segment.kind} id={segment.id} fallbackLabel={segment.label} />
          );
        }
        if (segment.type === "bareEntityId") {
          return <BareEntityRef id={segment.id} />;
        }
        return <BareRefText value={segment.value} allowed={allowed()} />;
      }}
    </For>
  );
}

function BareRefText(props: { value: string; allowed: ReadonlySet<string> }) {
  const segments = createMemo(() =>
    splitBareEntityIds(props.value, BARE_ENTITY_LIMIT, props.allowed),
  );
  return (
    <For each={segments()}>
      {(segment) => (segment.type === "ref" ? <BareEntityRef id={segment.id} /> : segment.value)}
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
  const base = useContext(HeadingBase);
  // The Chat title is the page's h1. A Message's own headings start at h2
  // (or `headingBase` inside nested cards) and never go below h6.
  const level = () => Math.min(Math.max(props.depth + base() - 1, base()), 6);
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

function LinkReferenceBlock(props: { node: LinkReference; label: string; children: JSX.Element }) {
  const definitions = useContext(LinkDefinitions);
  const url = () => definitions().get(props.node.identifier.toUpperCase());
  return (
    <Show when={url()} fallback={<span>{props.children}</span>}>
      <MarkdownLink url={url() ?? ""} label={props.label}>
        {props.children}
      </MarkdownLink>
    </Show>
  );
}

function MarkdownLink(props: { url: string; label: string; children: JSX.Element }) {
  const entity = createMemo(() => {
    const direct = parseEntityLink(props.url);
    if (direct !== null) return direct;
    const space = parseSameOriginSpaceLink(props.url, spaceLinkOrigins());
    return space === null ? null : { kind: space.kind, id: space.id };
  });
  const fallbackLabel = createMemo(() => {
    const label = props.label.trim();
    if (label === props.url.trim()) return undefined;
    if (parseSameOriginSpaceLink(label, spaceLinkOrigins()) !== null) return undefined;
    return props.label;
  });
  return (
    <Show
      when={entity()}
      fallback={<ExternalMarkdownLink url={props.url}>{props.children}</ExternalMarkdownLink>}
    >
      {(reference) => (
        <EntityRefLink
          kind={reference().kind}
          id={reference().id}
          fallbackLabel={fallbackLabel()}
        />
      )}
    </Show>
  );
}

function ExternalMarkdownLink(props: { url: string; children: JSX.Element }) {
  const href = () => externalLink(props.url);
  const globe = () => {
    const link = href();
    return link !== null && (link.startsWith("https:") || link.startsWith("http:"));
  };
  const [anchor, setAnchor] = createSignal<HTMLAnchorElement>();
  const tip = useTooltip({
    content: () => href() ?? undefined,
    anchor,
    describe: () => true,
    keyboardFocusOnly: true,
  });
  return (
    <>
      <Show when={href()} fallback={<span class="md-link-refused">{props.children}</span>}>
        <a
          ref={setAnchor}
          class="md-link"
          href={href() ?? undefined}
          target="_blank"
          rel="noopener noreferrer"
          onMouseEnter={tip.onMouseEnter}
          onMouseLeave={tip.onMouseLeave}
          onPointerDown={tip.onPointerDown}
          onFocus={tip.onFocusIn}
          onBlur={tip.onFocusOut}
        >
          <Show when={globe()}>
            <Icon name="globe" class="md-link__icon" />
          </Show>
          {props.children}
        </a>
      </Show>
      <TooltipPopover
        anchor={anchor()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={href() ?? undefined}
        onClose={tip.hide}
      />
    </>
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
    // biome-ignore lint/a11y/noNoninteractiveTabindex: horizontally scrollable table wrapper takes focus so keyboard users can scroll wide tables.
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
    align === "center"
      ? "md-cell md-cell--center"
      : align === "right"
        ? "md-cell md-cell--right"
        : "md-cell";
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

function renderCodeBlock(code: string, lang?: string | null): JSX.Element {
  const onExpandDiagram = useContext(DiagramExpand);
  const normalized = lang?.trim().toLowerCase() ?? "";
  if (normalized === "mermaid") {
    return <MermaidBlock code={code} lang={lang} onExpandDiagram={onExpandDiagram()} />;
  }
  if (normalized === "vega-lite" || normalized === "vegalite") {
    return <VegaChartBlock code={code} lang={lang} onExpandDiagram={onExpandDiagram()} />;
  }
  return <CodeBlock code={code} lang={lang} />;
}
