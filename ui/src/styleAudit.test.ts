// The static audit the design contract promises: the phone's touch and field
// floors, the socket's corner, the one set of contract breakpoints, and the
// typographic and colour limits. It reads the stylesheets themselves, so a
// quiet number that slips below the floor fails without a browser.
import { readdirSync, readFileSync } from "node:fs";
import { join, relative, resolve } from "node:path";
import { describe, expect, it } from "vitest";

const src = resolve(process.cwd(), "src");

function sheets(dir = src): Array<{ path: string; css: string }> {
  const found: Array<{ path: string; css: string }> = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) found.push(...sheets(path));
    else if (entry.name.endsWith(".css")) {
      found.push({ path: relative(src, path), css: readFileSync(path, "utf8") });
    }
  }
  return found;
}

const all = sheets();

// Every @media body whose query carries the given max-width.
function media(css: string, width: number): string[] {
  const bodies: string[] = [];
  const marker = `@media (max-width: ${width}px) {`;
  let at = css.indexOf(marker);
  while (at >= 0) {
    const open = css.indexOf("{", at);
    let depth = 1;
    let end = open + 1;
    while (depth > 0 && end < css.length) {
      if (css[end] === "{") depth += 1;
      if (css[end] === "}") depth -= 1;
      end += 1;
    }
    bodies.push(css.slice(open + 1, end - 1));
    at = css.indexOf(marker, end);
  }
  return bodies;
}

// The declarations of every rule inside the phone's blocks that names one
// selector exactly (a selector list may share the rule).
function phoneRule(file: string, selector: string): string {
  const sheet = all.find((known) => known.path === file);
  if (!sheet) throw new Error(`no ${file}`);
  const found: string[] = [];
  for (const body of media(sheet.css, 900)) {
    for (const match of body.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
      const selectors = (match[1] ?? "").split(",").map((one) => one.trim());
      if (selectors.includes(selector)) found.push(match[2] ?? "");
    }
  }
  if (found.length === 0) throw new Error(`no ${selector} in ${file} at 900px`);
  return found.join(";");
}

function declaration(body: string, property: string): string {
  const values = [...body.matchAll(new RegExp(`(?:^|;|\\s)${property}:\\s*([^;]+);`, "g"))].map(
    (match) => match[1]?.trim() ?? "",
  );
  const value = values.at(-1);
  if (!value) throw new Error(`no ${property}`);
  return value;
}

describe("the static style audit", () => {
  it("keeps only the contract breakpoints", () => {
    const found = new Set<number>();
    for (const { css } of all) {
      for (const match of css.matchAll(/@media \(max-width: (\d+)px\)/g)) {
        found.add(Number(match[1]));
      }
    }
    expect([...found].sort((left, right) => left - right)).toEqual([360, 560, 900, 1080, 1280]);
  });

  it("keeps every phone control on the 40px floor and the page circle at 44px", () => {
    const targets: Array<[string, string, string, string?]> = [
      ["app/styles.css", ".page__back", "44px", "44px"],
      ["app/styles.css", ".bot-model__trigger", "40px"],
      ["app/styles.css", ".bot-model__row", "40px"],
      ["app/styles.css", ".row__remove", "40px", "40px"],
      ["app/styles.css", ".spaces__close", "40px", "40px"],
      ["app/styles.css", ".spacelist__action", "40px", "40px"],
      ["pages/library/ui/LibraryPage.css", ".package-detail__tool-toggle", "40px"],
      ["pages/chat/ui/RunDetailsView.css", ".run-details__back", "44px", "44px"],
      ["pages/chat/ui/RunDetailsView.css", ".run-details__toggle", "40px"],
      ["pages/chat/ui/RunDetailsView.css", ".run-details__retry", "40px"],
      ["pages/chat/ui/RunDetailsView.css", ".run-details__page", "40px"],
      ["pages/chat/ui/RunDetailsView.css", ".run-details__image", "40px"],
      ["pages/chat/ui/RunDetailsView.css", ".run-details__subagent", "40px"],
      // The Hosted Space chip and its inline invitation form keep the same
      // floor on a phone as the rest of the roster.
      ["app/styles.css", ".spacechip", "44px"],
      ["app/styles.css", ".spacejoin__input", "44px"],
      ["app/styles.css", ".spacejoin__actions .btn", "44px"],
    ];
    for (const [file, selector, floor, wide] of targets) {
      const body = phoneRule(file, selector);
      const heights = [...body.matchAll(/(?:^|;|\s)(?:min-height|height):\s*([^;]+);/g)];
      expect(heights.at(-1)?.[1]?.trim(), `${selector} in ${file}`).toBe(floor);
      if (wide) {
        const widths = [...body.matchAll(/(?:^|;|\s)width:\s*([^;]+);/g)];
        expect(widths.at(-1)?.[1]?.trim(), `${selector} width in ${file}`).toBe(wide);
      }
    }
    const tab = phoneRule("pages/chat/ui/ChatView.css", ".chat__group-view-button");
    expect(declaration(tab, "min-height")).toBe("40px");
    expect(
      declaration(phoneRule("pages/chat/ui/ChatView.css", ".chat__group-view"), "height"),
    ).toBe("44px");
  });

  it("keeps the Bot details tabs on one scrollable row", () => {
    const tabs = phoneRule("app/styles.css", ".bot-panel__tabs");
    expect(declaration(tabs, "flex-wrap")).toBe("nowrap");
    expect(declaration(tabs, "overflow-x")).toBe("auto");
  });

  it("keeps every phone field at 16px text", () => {
    const fields: Array<[string, string]> = [
      ["app/styles.css", ".search__select"],
      ["app/styles.css", ".group-members__role-select"],
      ["app/styles.css", ".spacelist__rename-input"],
      ["pages/boards/ui/BoardsPage.css", ".boards-page__attach .input"],
      ["shared/ui/TaskList/TaskList.css", ".task-list__assignee .input"],
    ];
    for (const [file, selector] of fields) {
      expect(declaration(phoneRule(file, selector), "font-size"), `${selector} in ${file}`).toBe(
        "16px",
      );
    }
  });

  it("keeps the sheet corner and the token radius on the screen controls", () => {
    expect(
      declaration(phoneRule("pages/boards/ui/BoardsPage.css", ".board-form"), "border-radius"),
    ).toBe("20px 20px 0 0");
    const styles = all.find((known) => known.path === "app/styles.css")?.css ?? "";
    for (const selector of [".screen__close", ".screen__retry"]) {
      const at = styles.indexOf(`${selector} {`);
      if (at < 0) throw new Error(`no ${selector}`);
      const body = styles.slice(styles.indexOf("{", at) + 1, styles.indexOf("}", at));
      expect(declaration(body, "border-radius")).toBe("var(--r-sm)");
    }
  });

  it("keeps Run details on the phone sheet and its reading measure", () => {
    const sheet = phoneRule("pages/chat/ui/RunDetailsView.css", ".run-details");
    expect(declaration(sheet, "border-radius")).toBe("20px 20px 0 0");
    const css = all.find((known) => known.path === "pages/chat/ui/RunDetailsView.css")?.css ?? "";
    const start = css.indexOf(".run-details__column {");
    const column = css.slice(start, css.indexOf("}", start) + 1);
    expect(declaration(column, "width")).toContain("--measure-read");
  });

  it("leaves no uppercase kickers, sub-13px type, or bare colour literals", () => {
    for (const { path, css } of all) {
      expect(css, path).not.toContain("text-transform: uppercase");
      for (const match of css.matchAll(/font-size:\s*(\d+)px/g)) {
        expect(Number(match[1]), `${path}: ${match[0]}`).toBeGreaterThanOrEqual(13);
      }
      for (const line of css.split("\n")) {
        expect(line, `${path}: ${line.trim()}`).not.toMatch(
          /^\s*(?:color|background(?:-color)?|border(?:-(?:top|right|bottom|left|color))?|outline(?:-color)?|box-shadow)\s*:\s*#[0-9a-f]{3,8}/i,
        );
      }
    }
  });
});
