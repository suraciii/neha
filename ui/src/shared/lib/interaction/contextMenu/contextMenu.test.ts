import { afterEach, describe, expect, it } from "vitest";
import { isContextMenuKey, shouldYieldToNativeContextMenu } from "./contextMenu";

afterEach(() => {
  window.getSelection()?.removeAllRanges();
  document.body.replaceChildren();
});

function contextMenu(
  currentTarget: Element,
  target: Element,
  options: Parameters<typeof shouldYieldToNativeContextMenu>[1] = {},
): boolean {
  const event = new MouseEvent("contextmenu", { bubbles: true, button: 2 });
  Object.defineProperty(event, "target", { value: target });
  Object.defineProperty(event, "currentTarget", { value: currentTarget });
  return shouldYieldToNativeContextMenu(event, options);
}

function makeRow(inner: string): { row: HTMLDivElement; target: Element } {
  const row = document.createElement("div");
  row.innerHTML = inner;
  document.body.append(row);
  return { row, target: row.querySelector("*") ?? row };
}

describe("shouldYieldToNativeContextMenu", () => {
  it("yields inside editable controls", () => {
    const { row, target } = makeRow("<textarea>draft</textarea>");
    expect(contextMenu(row, target)).toBe(true);
    const editable = document.createElement("div");
    editable.setAttribute("contenteditable", "true");
    editable.innerHTML = "<span>text</span>";
    document.body.append(editable);
    expect(contextMenu(row, editable.querySelector("span")!)).toBe(true);
    const plaintext = document.createElement("div");
    plaintext.setAttribute("contenteditable", "plaintext-only");
    plaintext.innerHTML = "<span>plain</span>";
    document.body.append(plaintext);
    expect(contextMenu(row, plaintext.querySelector("span")!)).toBe(true);
  });

  it("yields on links unless the caller opts in, and on code unless opted in", () => {
    const link = makeRow('<a href="/docs"><span>Docs</span></a>');
    expect(contextMenu(link.row, link.target)).toBe(true);
    expect(contextMenu(link.row, link.target, { allowInsideLink: true })).toBe(false);
    const code = makeRow("<pre><code><span>const x = 1;</span></code></pre>");
    expect(contextMenu(code.row, code.target)).toBe(true);
    expect(contextMenu(code.row, code.target, { allowInsideCode: true })).toBe(false);
  });

  it("yields only for a non-empty selection that intersects the row", () => {
    const row = document.createElement("div");
    row.innerHTML = "<span>hello world</span><span>other</span>";
    document.body.append(row);
    const first = row.children[0]!;
    const range = document.createRange();
    range.selectNodeContents(first);
    const selection = window.getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
    expect(contextMenu(row, first)).toBe(true);
    // Empty selections never hijack the native menu.
    selection.removeAllRanges();
    expect(contextMenu(row, first)).toBe(false);
    // A selection outside the row leaves the row's own menu in charge.
    const outside = document.createElement("p");
    outside.textContent = "selected elsewhere";
    document.body.append(outside);
    const otherRange = document.createRange();
    otherRange.selectNodeContents(outside);
    selection.addRange(otherRange);
    expect(contextMenu(row, first)).toBe(false);
  });
});

describe("isContextMenuKey", () => {
  it("matches the ContextMenu key and Shift+F10 only", () => {
    expect(isContextMenuKey(new KeyboardEvent("keydown", { key: "ContextMenu" }))).toBe(true);
    expect(isContextMenuKey(new KeyboardEvent("keydown", { key: "F10", shiftKey: true }))).toBe(
      true,
    );
    expect(isContextMenuKey(new KeyboardEvent("keydown", { key: "F10" }))).toBe(false);
    expect(isContextMenuKey(new KeyboardEvent("keydown", { key: "Enter", shiftKey: true }))).toBe(
      false,
    );
  });
});
