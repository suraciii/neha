import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  DirectoryEntryView,
  IndexEntryView,
  InstalledPlugin,
  PluginBrowseView as PluginBrowseData,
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

function installedPackage(name: string, overrides: Partial<InstalledPlugin> = {}): InstalledPlugin {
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

function browse(packages: IndexEntryView[]): PluginBrowseData {
  return {
    indexes: [
      { url: "builtin://official", state: "ready", error: null, fetched_at: null, trusted: false },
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
  const onDetails = vi.fn(async () => {});
  const onInstall = vi.fn(async () => {});
  const onUpdate = vi.fn(async () => {});
  const onDirectorySearch = vi.fn(async () => {});
  const onDirectoryOpen = vi.fn(async () => {});
  const onSource = vi.fn((source: BrowseFilter["source"]) => {
    setFilter({ ...filter(), source });
  });
  const onClearFilters = vi.fn(() => {
    setFilter({ ...browseFilterStart });
  });
  const base: PluginBrowseViewProps = {
    data: browse([entry({ name: "notion" }), entry({ name: "reports" })]),
    loading: false,
    busy: false,
    error: null,
    isAdmin: true,
    packagesLoaded: true,
    installed: [],
    hasAddedResults: false,
    onDetails,
    onInstall,
    onUpdate,
    directory: null,
    directoryBusy: false,
    directoryError: null,
    onDirectorySearch,
    onDirectoryOpen,
    filter: filter(),
    onSource,
    onClearFilters,
    ...rest,
  };
  const view = render(() => (
    <PluginBrowseView
      {...base}
      filter={filter()}
      onSource={onSource}
      onClearFilters={onClearFilters}
    />
  ));
  flush();
  return {
    view,
    filter,
    onDetails,
    onInstall,
    onUpdate,
    onDirectorySearch,
    onDirectoryOpen,
    onSource,
    onClearFilters,
  };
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
    const { view, onInstall, onUpdate, onDetails } = renderView({
      data: browse([entry({ name: "notion" }), reports, entry({ name: "search" })]),
      installed: [installedPackage("search"), installedPackage("reports")],
    });

    expect(view.container.querySelector('[data-browse-name="notion"]')).toBeTruthy();
    const reportsRow = view.container.querySelector<HTMLElement>('[data-browse-name="reports"]');
    expect(reportsRow).toBeTruthy();
    expect(reportsRow?.textContent).not.toContain("1.1.0");
    expect(view.container.querySelector('[data-browse-name="search"]')).toBeNull();
    expect(view.container.querySelector(".browse__section-head h2")?.textContent).toBe("Discover");

    const notion = view.container.querySelector<HTMLElement>('[data-browse-name="notion"]');
    if (!notion) throw new Error("no notion row");
    flush(() => fireEvent.click(button(notion, "Install")));
    expect(onInstall).toHaveBeenCalledWith(expect.objectContaining({ name: "notion" }));
    flush(() => fireEvent.click(button(reportsRow as HTMLElement, "Update")));
    expect(onUpdate).toHaveBeenCalledWith(expect.objectContaining({ name: "reports" }));
    flush(() => fireEvent.click(reportsRow?.querySelector("[data-browse-open]") as HTMLElement));
    expect(onDetails).toHaveBeenCalledWith(expect.objectContaining({ name: "reports" }));
  });

  it("lists search-hit installed rows under Installed without a second Install button", () => {
    const search = entry({ name: "search", description: "Searches the web.", installed: true });
    const { view, onDetails } = renderView({
      data: browse([entry({ name: "notion" }), search]),
      installed: [installedPackage("search")],
      filter: { ...browseFilterStart, query: "web" },
    });
    const row = view.container.querySelector<HTMLElement>('[data-browse-name="search"]');
    if (!row) throw new Error("no installed match row");
    const installedHead = view.container.querySelector(".browse__installed-head");
    expect(installedHead?.querySelector("h2")?.textContent).toBe("Installed");
    expect(installedHead?.nextElementSibling?.contains(row)).toBe(true);
    expect(row.querySelector('[data-browse-action="install"]')).toBeNull();
    flush(() => fireEvent.click(row.querySelector("[data-browse-open]") as HTMLElement));
    expect(onDetails).toHaveBeenCalledWith(expect.objectContaining({ name: "search" }));
    expect(view.container.querySelector('[data-browse-name="notion"]')).toBeNull();
  });

  it("keeps a Member's update state read-only", () => {
    const reports = entry({
      name: "reports",
      installed: true,
      installed_version: "1.0.0",
      version: "1.1.0",
      update_available: true,
    });
    const { view } = renderView({
      data: browse([reports]),
      installed: [installedPackage("reports")],
      isAdmin: false,
    });
    const row = view.container.querySelector<HTMLElement>('[data-browse-name="reports"]');
    expect(row?.textContent).toContain("Update available");
    expect(row?.querySelector("button")).toBeTruthy();
    expect(view.container.querySelector('[data-browse-action="update"]')).toBeNull();
    expect(view.container.textContent).toContain("An Admin adds plugins to this Space");
  });

  it("filters by source and shows the empty state with Clear filters", () => {
    const remote = entry({ index: 1, name: "reports", description: "Writes the weekly report." });
    const builtin = entry({ name: "context7" });
    const { view, filter, onSource } = renderView({
      data: browse([builtin, remote]),
    });
    flush(() => fireEvent.click(button(view.container, "Remote indexes")));
    expect(onSource).toHaveBeenCalledWith("remote");
    expect(filter().source).toBe("remote");
    expect(view.container.querySelector('[data-browse-name="reports"]')).toBeTruthy();
    expect(view.container.querySelector('[data-browse-name="context7"]')).toBeNull();

    const search = { ...browseFilterStart, query: "nothing-here" };
    const empty = renderView({ data: browse([builtin, remote]), filter: search });
    expect(empty.view.container.querySelector(".browse__no-match")?.textContent).toContain(
      "No plugin matches “nothing-here”.",
    );
    flush(() => fireEvent.click(button(empty.view.container, "Clear filters")));
    expect(empty.onClearFilters).toHaveBeenCalled();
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
      data: browse([entry({ index: 1, name: "gmail", description: "A private mail bridge." })]),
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
    const form = view.container.querySelector<HTMLFormElement>(
      'form[data-form="directory-search"]',
    );
    if (!form) throw new Error("no directory search form");
    flush(() => fireEvent.submit(form));
    expect(onDirectorySearch).not.toHaveBeenCalled();

    flush(() => fireEvent.input(input, { target: { value: "  draw  " } }));
    expect(submit()?.disabled).toBe(false);
    const ready = submit();
    if (!ready) throw new Error("no directory submit");
    flush(() => fireEvent.click(ready));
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

  it("lets a Member preview public directory results and distinguishes custom-URL policy", () => {
    const verified = directoryEntry();
    const { view, onDirectoryOpen } = renderView({
      data: { ...browse([entry({ name: "notion" })]), public_directory_kind: "integrations_sh" },
      directory: { query: "draw", entries: [verified], truncated: false },
      isAdmin: false,
    });

    const open = view.container.querySelector<HTMLButtonElement>(
      `[data-directory-open="${verified.mcp_url}"]`,
    );
    expect(open).toBeTruthy();
    expect(view.container.querySelector("[data-directory-entry]")?.textContent).toContain(
      "Official domain verified",
    );
    expect(view.container.textContent).toContain(
      "Preview any server below to add it for yourself, or ask an Admin to install it for the whole Space.",
    );
    if (!open) throw new Error("expected Member directory open button");
    flush(() => fireEvent.click(open));
    expect(onDirectoryOpen).toHaveBeenCalledWith(verified);
    cleanup();

    const adminOnly = renderView({
      data: {
        ...browse([entry({ name: "notion" })]),
        public_directory_kind: "integrations_sh",
        allow_custom_mcp_urls: false,
      },
      directory: { query: "draw", entries: [verified], truncated: false },
      isAdmin: false,
    });
    expect(adminOnly.view.container.textContent).toContain(
      "Preview any server below; an Admin adds directory plugins to this Space.",
    );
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
