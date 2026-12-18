import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  DirectoryEntryView,
  IndexEntryView,
  InstalledPackage,
  PackageBrowseView,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { type BrowseFilter, browseFilterStart } from "../model/browseFilter";
import PluginBrowseView, { type PluginBrowseViewProps } from "./PluginBrowseView";

function entry(overrides: Partial<IndexEntryView> = {}): IndexEntryView {
  return {
    index: 0,
    name: "package",
    version: "1.0.0",
    description: "A package from the directory.",
    category: "Tools",
    keywords: [],
    installed: false,
    icon: null,
    installed_version: null,
    update_available: false,
    ...overrides,
  };
}

function installedPackage(
  name: string,
  overrides: Partial<InstalledPackage> = {},
): InstalledPackage {
  return {
    plugin: name,
    name,
    version: "1.0.0",
    commit: null,
    digest: `sha256:${"1".repeat(64)}`,
    source: `https://index.example.com/${name}`,
    enabled: true,
    servers: [],
    skills: [],
    ...overrides,
  };
}

function browse(packages: IndexEntryView[]): PackageBrowseView {
  return {
    indexes: [
      {
        url: "builtin://official",
        state: "ready",
        error: null,
        fetched_at: null,
        trusted: false,
      },
      {
        url: "https://index.example.com",
        state: "ready",
        error: null,
        fetched_at: null,
        trusted: false,
      },
    ],
    packages,
    truncated: false,
    public_directory_kind: null,
    allow_custom_mcp_urls: true,
  };
}

function directoryEntry(overrides: Partial<DirectoryEntryView> = {}): DirectoryEntryView {
  return {
    name: "drawio",
    version: "1.0.0",
    description: "Create and edit diagrams.",
    homepage: "https://www.drawio.example/",
    mcp_url: "https://mcp.drawio.example/mcp",
    headers: {},
    auth_required: false,
    first_party: true,
    official: true,
    ...overrides,
  };
}

function renderView(overrides: Partial<PluginBrowseViewProps> = {}) {
  const { filter: initialFilter, ...rest } = overrides;
  const [filter, setFilter] = createSignal<BrowseFilter>(
    initialFilter === undefined ? { ...browseFilterStart } : { ...initialFilter },
  );
  const onManualAdd = vi.fn();
  const onInstall = vi.fn(async () => {});
  const onUpdate = vi.fn(async () => {});
  const onDirectorySearch = vi.fn(async () => {});
  const onDirectoryOpen = vi.fn(async () => {});
  const props: PluginBrowseViewProps = {
    data: browse([entry({ name: "notion" }), entry({ name: "reports" })]),
    loading: false,
    busy: false,
    error: null,
    isAdmin: true,
    packagesLoaded: true,
    installed: [],
    hasAddedResults: false,
    onRefresh: vi.fn(async () => {}),
    onManualAdd,
    onDetails: vi.fn(async () => {}),
    onInstall,
    onUpdate,
    directory: null,
    directoryBusy: false,
    directoryError: null,
    onDirectorySearch,
    onDirectoryOpen,
    filter: filter(),
    onFilter: (next) => setFilter(next),
    ...rest,
  };
  const view = render(() => (
    <PluginBrowseView {...props} filter={filter()} onFilter={(next) => setFilter(next)} />
  ));
  flush();
  return { view, filter, onManualAdd, onInstall, onUpdate, onDirectorySearch, onDirectoryOpen };
}

function categorizedPackages(): IndexEntryView[] {
  return [
    entry({ name: "notion", category: "Tools" }),
    entry({ name: "github", category: "Developer tools" }),
    entry({ name: "reports", category: "Writing" }),
    entry({ name: "linear", category: "Design" }),
  ];
}

function button(within: HTMLElement, label: string): HTMLButtonElement {
  const found = [...within.querySelectorAll("button")].find(
    (candidate) => candidate.textContent?.trim() === label,
  );
  if (!found) throw new Error(`no ${label} button`);
  return found;
}

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  flush(() => setLocale("en-US"));
});

describe("PluginBrowseView", () => {
  it("drops installed rows without an update and keeps update rows actionable", () => {
    const reports = entry({
      name: "reports",
      installed: true,
      installed_version: "1.0.0",
      version: "1.1.0",
      update_available: true,
    });
    const { view, onManualAdd, onInstall, onUpdate } = renderView({
      data: browse([entry({ name: "notion" }), reports, entry({ name: "search" })]),
      installed: [installedPackage("search"), installedPackage("reports")],
    });

    expect(view.container.querySelector('[data-browse-name="notion"]')).toBeTruthy();
    const reportsRow = view.container.querySelector<HTMLElement>('[data-browse-name="reports"]');
    expect(reportsRow).toBeTruthy();
    expect(reportsRow?.textContent).not.toContain("1.1.0");
    expect(view.container.querySelector('[data-browse-name="search"]')).toBeNull();
    expect(view.container.querySelector(".browse__section-head h2")?.textContent).toBe("Discover");

    flush(() => fireEvent.click(button(view.container, "Add")));
    expect(onInstall).toHaveBeenCalledWith(expect.objectContaining({ name: "notion" }));
    flush(() => fireEvent.click(button(view.container, "Update")));
    expect(onUpdate).toHaveBeenCalledWith(expect.objectContaining({ name: "reports" }));
    const manual = button(view.container, "Manual add");
    expect(manual.hasAttribute("data-plugins-manual-add")).toBe(true);
    flush(() => fireEvent.click(manual));
    expect(onManualAdd).toHaveBeenCalledOnce();
  });

  it("folds extra categories behind an accessible More on a phone", () => {
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: query === "(max-width: 900px)" || query === "(max-width: 560px)",
      media: query,
      onchange: null,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      addListener: vi.fn(),
      removeListener: vi.fn(),
      dispatchEvent: vi.fn(() => true),
    }));
    const { view, filter } = renderView({ data: browse(categorizedPackages()) });

    const more = view.container.querySelector<HTMLSelectElement>(
      'select[aria-label="More categories"]',
    );
    if (!more) throw new Error("no More categories select");
    expect([...more.options].map((option) => option.value)).toContain("Design");
    expect(view.container.querySelector(".browse__more")?.textContent).toContain("More");

    flush(() => fireEvent.change(more, { target: { value: "Design" } }));
    expect(filter().category).toBe("Design");
    expect(view.container.querySelector('[data-browse-name="linear"]')).toBeTruthy();
    expect(view.container.querySelector('[data-browse-name="notion"]')).toBeNull();
    expect(view.container.querySelector(".browse__more")?.textContent).toContain("Design");
  });

  it("keeps More outside the chip scroller at 320 and shortens the search hint", () => {
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches:
        query === "(max-width: 900px)" ||
        query === "(max-width: 560px)" ||
        query === "(max-width: 360px)",
      media: query,
      onchange: null,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      addListener: vi.fn(),
      removeListener: vi.fn(),
      dispatchEvent: vi.fn(() => true),
    }));
    const { view } = renderView({ data: browse(categorizedPackages()) });

    expect(view.container.querySelector(".browse__category-wrap > .browse__more")).toBeTruthy();
    expect(view.container.querySelectorAll(".browse__categories .chip--button")).toHaveLength(1);
    expect(
      view.container.querySelector<HTMLInputElement>('input[name="browse_search"]')?.placeholder,
    ).toBe("Search plugins");
  });

  it("focuses the search with /, clears the query, and clears an empty filter", () => {
    const { view, filter } = renderView();
    const search = view.container.querySelector<HTMLInputElement>('input[name="browse_search"]');
    if (!search) throw new Error("no search input");

    flush(() => fireEvent.keyDown(document.body, { key: "/" }));
    expect(document.activeElement).toBe(search);

    flush(() => fireEvent.input(search, { target: { value: "notion" } }));
    const clear = view.container.querySelector<HTMLButtonElement>(".search-input__clear");
    if (!clear) throw new Error("no clear-search button");
    flush(() => fireEvent.click(clear));
    expect(filter().query).toBe("");
    expect(search.value).toBe("");

    flush(() => fireEvent.input(search, { target: { value: "nothing-here" } }));
    expect(view.container.querySelector(".browse__no-match")?.textContent).toContain(
      "No plugin matches “nothing-here”.",
    );
    flush(() => fireEvent.click(button(view.container, "Clear filters")));
    expect(filter()).toEqual(browseFilterStart);
  });

  it("does not claim an empty directory when Added holds the matches", () => {
    const { view } = renderView({
      hasAddedResults: true,
      filter: { ...browseFilterStart, query: "nothing-here" },
    });

    expect(view.container.querySelector(".browse__no-match")).toBeNull();
    expect(view.container.querySelector(".browse__section-head")).toBeNull();
  });

  it("keeps another index's same-name package in its own words", () => {
    flush(() => setLocale("zh-CN"));
    const { view } = renderView({
      data: browse([
        entry({
          index: 1,
          name: "gmail",
          description: "A private mail bridge.",
        }),
      ]),
    });
    const row = view.container.querySelector('[data-browse-name="gmail"]');
    if (row === null) throw new Error("no gmail row");
    expect(row.querySelector(".browse__name")?.textContent).toBe("gmail");
    expect(row.querySelector(".browse__description")?.textContent).toBe("A private mail bridge.");
  });

  it("offers the public directory search only when the Deployment enables one", () => {
    const { view: plain } = renderView();
    expect(plain.container.querySelector("[data-directory-search-toggle]")).toBeNull();
    expect(plain.container.querySelector('input[name="directory_search"]')).toBeNull();

    const { view, onDirectorySearch } = renderView({
      data: { ...browse([entry({ name: "notion" })]), public_directory_kind: "integrations_sh" },
    });
    const toggle = button(view.container, "Search public MCP directory");
    expect(toggle.hasAttribute("data-directory-search-toggle")).toBe(true);
    // Opening the search reveals the field; nothing has been sent yet.
    expect(view.container.querySelector('input[name="directory_search"]')).toBeNull();
    flush(() => fireEvent.click(toggle));
    const input = view.container.querySelector<HTMLInputElement>('input[name="directory_search"]');
    if (!input) throw new Error("no directory search input");
    const submit = () => view.container.querySelector<HTMLButtonElement>("[data-directory-submit]");
    expect(submit()?.disabled).toBe(true);
    expect(onDirectorySearch).not.toHaveBeenCalled();

    // Typing stays local; fewer than three characters never ask the Space.
    flush(() => fireEvent.input(input, { target: { value: "dr" } }));
    expect(submit()?.disabled).toBe(true);
    expect(view.container.querySelector("[data-directory-hint]")?.textContent).toContain(
      "Enter at least 3 characters",
    );
    flush(() =>
      fireEvent.submit(view.container.querySelector('form[data-form="directory-search"]')!),
    );
    expect(onDirectorySearch).not.toHaveBeenCalled();

    flush(() => fireEvent.input(input, { target: { value: "  draw  " } }));
    expect(submit()?.disabled).toBe(false);
    flush(() => fireEvent.click(submit()!));
    expect(onDirectorySearch).toHaveBeenCalledWith("draw");
  });

  it("labels directory results by verification and opens a preview for an Admin", () => {
    const verified = directoryEntry();
    const community = directoryEntry({
      name: "community-tool",
      mcp_url: "https://mcp.community.example/mcp",
      first_party: false,
      official: false,
      auth_required: true,
    });
    const { view, onDirectoryOpen } = renderView({
      data: { ...browse([entry({ name: "notion" })]), public_directory_kind: "mcp_registry" },
      directory: { query: "draw", entries: [verified, community], truncated: false },
    });

    const rows = view.container.querySelectorAll<HTMLElement>("[data-directory-entry]");
    expect(rows).toHaveLength(2);
    expect(rows[0]?.getAttribute("data-directory-verification")).toBe("first-party");
    expect(rows[0]?.textContent).toContain("Official domain verified");
    expect(rows[1]?.getAttribute("data-directory-verification")).toBe("community");
    expect(rows[1]?.textContent).toContain("Community registry");
    expect(rows[1]?.textContent).toContain("Sign-in required");

    const open = view.container.querySelector<HTMLButtonElement>(
      `[data-directory-open="${verified.mcp_url}"]`,
    );
    if (!open) throw new Error("no directory entry button");
    flush(() => fireEvent.click(open));
    expect(onDirectoryOpen).toHaveBeenCalledWith(verified);
  });

  it("keeps directory results read-only for a Member", () => {
    const verified = directoryEntry();
    const { view, onDirectoryOpen } = renderView({
      data: { ...browse([entry({ name: "notion" })]), public_directory_kind: "integrations_sh" },
      directory: { query: "draw", entries: [verified], truncated: false },
      isAdmin: false,
    });

    expect(view.container.querySelector("[data-directory-open]")).toBeNull();
    expect(view.container.querySelector("[data-directory-entry]")?.textContent).toContain(
      "Official domain verified",
    );
    expect(view.container.textContent).toContain("An Admin adds directory packages to this Space.");
    expect(onDirectoryOpen).not.toHaveBeenCalled();
  });

  it("orders official built-ins for a Chinese reader without reordering remote packages", () => {
    const packages = [
      entry({ name: "email" }),
      entry({ name: "context7" }),
      entry({ name: "sentry" }),
      entry({ name: "fastmail" }),
      entry({ name: "linear" }),
      entry({ index: 1, name: "remote-z" }),
      entry({ name: "gmail" }),
      entry({ name: "notion" }),
      entry({ name: "coding" }),
      entry({ index: 1, name: "remote-a" }),
      entry({ name: "excalidraw" }),
      entry({ name: "drawio" }),
    ];
    flush(() => setLocale("zh-CN"));
    const { view } = renderView({ data: browse(packages) });
    const rendered = [...view.container.querySelectorAll<HTMLElement>("[data-browse-name]")].map(
      (row) => row.getAttribute("data-browse-name"),
    );
    expect(rendered).toEqual([
      "email",
      "drawio",
      "excalidraw",
      "coding",
      "notion",
      "gmail",
      "linear",
      "fastmail",
      "sentry",
      "context7",
      "remote-z",
      "remote-a",
    ]);
  });
});
