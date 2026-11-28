// The Admin's Browse tab: the packages the Space's indexes offer, the page that
// reads one before it is installed, and the install that follows.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { ProtocolError } from "./lib/ws";
import {
  browseView,
  indexEntry,
  indexPreview,
  indexState,
  readyIndex,
  space,
  unavailableIndex,
} from "./test/fakeSpace";
import { button, drain, element, record, renderApp, useView, type View } from "./test/view";

vi.mock("./lib/ws", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./lib/ws")>()),
  Commands: (await import("./test/fakeSpace")).FakeCommands,
}));

useView();

function pressRail(view: View, label: string) {
  const entry = [...view.container.querySelectorAll<HTMLElement>(".rail__item")].find(
    (candidate) => candidate.getAttribute("aria-label") === label,
  );
  if (!entry) throw new Error(`no ${label} entry in the rail`);
  flush(() => fireEvent.click(entry));
}

function click(target: HTMLElement) {
  flush(() => fireEvent.click(target));
}

function type(input: HTMLInputElement, value: string) {
  flush(() => fireEvent.input(input, { target: { value } }));
}

// Renders the client and waits for the shell a signed-in account sees.
async function boot(): Promise<View> {
  const view = renderApp();
  await waitFor(() => expect(view.container.querySelectorAll(".rail__item")).toHaveLength(6));
  return view;
}

// Opens the Integrations page from the rail.
async function openIntegrations(view: View): Promise<void> {
  pressRail(view, "Integrations");
  await waitFor(() => expect(element(view, ".library > h1").textContent).toBe("Integrations"));
}

// Opens the Browse tab and waits for the index read it asks for.
async function openBrowse(view: View): Promise<void> {
  click(button(view, "Browse"));
  await waitFor(() => expect(view.container.querySelector("[data-browse-name]")).toBeTruthy());
}

// What the browse page read: the refresh flag of every `plugin_browse` it sent.
function browseReads(): boolean[] {
  return space.frames
    .filter((frame) => frame.name === "plugin_browse")
    .map((frame) => (frame.args as { refresh: boolean }).refresh);
}

// One package row of the Browse tab, by the name the index gave it.
function row(view: View, name: string): HTMLElement {
  return element<HTMLElement>(view, `[data-browse-name="${name}"]`);
}

function hasRow(view: View, name: string): boolean {
  return view.container.querySelector(`[data-browse-name="${name}"]`) !== null;
}

// One fact the open preview page states. The install pins what the page showed,
// so a test reads it from the page rather than from the fixture.
function previewFact(view: View, label: string): string {
  const page = element<HTMLElement>(view, "[data-package-detail]");
  const fact = [...page.querySelectorAll(".fact")].find(
    (candidate) => candidate.querySelector(".fact__label")?.textContent?.trim() === label,
  );
  const value = fact?.querySelector(".fact__value")?.textContent?.trim();
  if (!value) throw new Error(`the preview page states no ${label}`);
  return value;
}

// One row's button, by the label it shows.
function rowButton(within: HTMLElement, label: string): HTMLButtonElement {
  const found = [...within.querySelectorAll("button")].find(
    (candidate) => candidate.textContent?.trim() === label,
  );
  if (!found) throw new Error(`no ${label} button in the row`);
  return found;
}

describe("the Browse tab", () => {
  it("stays away from a Member, who sends no browse read", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    const view = await boot();
    await openIntegrations(view);
    await waitFor(() => expect(space.asked).toContain("mcp_list"));

    expect(view.container.querySelector(".library__tabs")).toBeNull();
    expect(view.container.textContent).not.toContain("Browse");
    expect(space.asked).not.toContain("plugin_browse");
    // The installed list is still the member's to see.
    expect(view.container.querySelector(".panel")).toBeTruthy();
  });

  it("groups the entries by category, with the index that failed reported quietly", async () => {
    const view = await boot();
    await openIntegrations(view);
    await openBrowse(view);

    // A row states what the index declared about the package.
    const reports = row(view, "reports");
    expect(reports.textContent).toContain("1.2.0");
    expect(reports.textContent).toContain("Writes the weekly report.");
    expect(reports.textContent).toContain("report");
    expect(reports.textContent).toContain("weekly");
    expect(reports.querySelector(".browse__installed")).toBeTruthy();
    expect(row(view, "search").querySelector(".browse__installed")).toBeNull();

    // Entries sit under the shelf the index files them under.
    const writing = element<HTMLElement>(view, '[data-browse-category="Writing"]');
    expect(writing.querySelector('[data-browse-name="reports"]')).toBeTruthy();
    expect(writing.querySelector('[data-browse-name="notes"]')).toBeTruthy();
    expect(writing.querySelector('[data-browse-name="search"]')).toBeNull();
    expect(
      element<HTMLElement>(view, '[data-browse-category="Tools"]').querySelector(
        '[data-browse-name="search"]',
      ),
    ).toBeTruthy();

    // The index that answered needs no row; the one that failed says why.
    const warnings = view.container.querySelectorAll(".browse__index-warning");
    expect(warnings).toHaveLength(1);
    expect(warnings[0]?.textContent).toContain(unavailableIndex);
    expect(warnings[0]?.textContent).toContain("the index answered 502");
    expect(view.container.textContent).not.toContain(readyIndex);
  });

  it("puts a package the index files under no category on the Other shelf", async () => {
    space.browse = browseView([indexState()], [indexEntry({ name: "loose" })]);
    const view = await boot();
    await openIntegrations(view);
    await openBrowse(view);

    const other = element<HTMLElement>(view, '[data-browse-category="Other"]');
    expect(other.querySelector('[data-browse-name="loose"]')).toBeTruthy();
  });

  it("searches names, descriptions, and keywords without regard to case", async () => {
    space.browse = browseView(
      [indexState()],
      [
        indexEntry({
          name: "reports",
          description: "Writes the weekly report.",
          keywords: ["analytics"],
        }),
        indexEntry({ name: "search", description: "Searches the web.", keywords: ["lookup"] }),
      ],
    );
    const view = await boot();
    await openIntegrations(view);
    await openBrowse(view);
    const search = element<HTMLInputElement>(view, 'input[name="browse_search"]');

    // A keyword, in another case.
    type(search, "ANALYTICS");
    expect(hasRow(view, "reports")).toBe(true);
    expect(hasRow(view, "search")).toBe(false);

    // A description.
    type(search, "web");
    expect(hasRow(view, "reports")).toBe(false);
    expect(hasRow(view, "search")).toBe(true);

    // A name.
    type(search, "repor");
    expect(hasRow(view, "reports")).toBe(true);
    expect(hasRow(view, "search")).toBe(false);

    // Nothing matches, and the page says so instead of showing an empty list.
    type(search, "nothing");
    expect(view.container.textContent).toContain("No package matches “nothing”.");
    expect(hasRow(view, "reports")).toBe(false);

    // Clearing the search brings every entry back.
    type(search, "");
    expect(hasRow(view, "reports")).toBe(true);
    expect(hasRow(view, "search")).toBe(true);
  });

  it("reads the indexes again when the Admin refreshes", async () => {
    const view = await boot();
    await openIntegrations(view);
    await openBrowse(view);
    expect(browseReads()).toEqual([false]);

    click(button(view, "Refresh"));
    await waitFor(() => expect(browseReads()).toEqual([false, true]));
    // The list stays on screen across the read.
    expect(row(view, "reports")).toBeTruthy();
  });

  it("keeps a read in flight when the Admin switches tabs", async () => {
    const view = await boot();
    await openIntegrations(view);
    space.holdBrowse();
    try {
      click(button(view, "Browse"));
      await waitFor(() => expect(space.asked).toContain("plugin_browse"));
      // The indexes are still being read when the Admin looks at the installed
      // list and comes back.
      click(button(view, "Installed"));
      click(button(view, "Browse"));
    } finally {
      space.releaseBrowse();
    }

    // The answer still lands on the tab that asked for it.
    await waitFor(() => expect(row(view, "reports")).toBeTruthy());
  });

  it("names the operator that configures indexes, and the empty answer once they do", async () => {
    space.browse = browseView([], []);
    const view = await boot();
    await openIntegrations(view);
    click(button(view, "Browse"));
    await waitFor(() =>
      expect(view.container.textContent).toContain("No package indexes are configured."),
    );
    expect(view.container.textContent).toContain("An operator configures the indexes");

    // Every configured index failed: the warning still reports each one, and
    // the page says the indexes offered nothing.
    space.browse = browseView(
      [
        indexState({
          url: unavailableIndex,
          state: "unavailable",
          error: "the index answered 502",
        }),
      ],
      [],
    );
    click(button(view, "Refresh"));
    await waitFor(() =>
      expect(view.container.textContent).toContain("The indexes offer no packages."),
    );
    expect(view.container.querySelectorAll(".browse__index-warning")).toHaveLength(1);
  });

  it("opens a preview page with what the install would bring and cancels without it", async () => {
    const view = await boot();
    await openIntegrations(view);
    await openBrowse(view);

    click(rowButton(row(view, "search"), "Details"));
    await waitFor(() => expect(view.container.querySelector("[data-package-detail]")).toBeTruthy());
    const page = element<HTMLElement>(view, "[data-package-detail]");
    const text = page.textContent ?? "";
    expect(text).toContain("search");
    expect(text).toContain("0.4.1");
    expect(text).toContain("What it brings");
    expect(text).toContain("Reports");
    expect(text).toContain("Weekly report");
    expect(text).toContain("Skipped");
    // The installed page's own state belongs to the record, not a preview.
    expect(text).not.toContain("State");
    expect(text).toContain("Back to Browse");

    // The install waits on one confirmation that keeps the operator assurance
    // and states the Space runs no code while installing, and cancelling sends
    // no command.
    click(button(view, "Install"));
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "This package is installed from an index an operator allows. The Space runs no code while it installs this package.",
      ),
    );
    expect(space.asked).not.toContain("plugin_install_index");
    click(button(view, "Cancel"));
    expect(view.container.textContent).not.toContain(
      "This package is installed from an index an operator allows.",
    );
    expect(space.asked).not.toContain("plugin_install_index");

    // The way back returns to the Browse list.
    click(button(view, "Back to Browse"));
    await waitFor(() => expect(view.container.querySelector("[data-browse-name]")).toBeTruthy());
  });

  it("installs the previewed entry and reads the lists the install changed", async () => {
    const view = await boot();
    await openIntegrations(view);
    await openBrowse(view);
    const pluginReads = () => space.frames.filter((frame) => frame.name === "plugin_list");
    expect(pluginReads()).toHaveLength(1);

    click(rowButton(row(view, "search"), "Details"));
    await waitFor(() => expect(button(view, "Install")).toBeTruthy());
    const digest = previewFact(view, "Content digest");
    const source = previewFact(view, "Source");
    click(button(view, "Install"));
    click(button(view, "Confirm"));

    // The preview closes and the Admin stays on Browse.
    await waitFor(() => expect(view.container.querySelector("[data-package-detail]")).toBeNull());
    await waitFor(() => expect(view.container.querySelector("[data-browse-name]")).toBeTruthy());
    expect(view.container.querySelector(".library__tabs .is-active")?.textContent).toBe("Browse");

    // The Space was asked to install that entry from its index, pinning the
    // digest and source the preview page stated.
    const install = space.frames.find((frame) => frame.name === "plugin_install_index");
    expect(install?.args).toEqual({
      index: readyIndex,
      name: "search",
      expected_digest: digest,
      expected_source: source,
    });

    // The installed list is read again, and Browse reads the indexes again, so
    // the entry now says the Space holds it.
    await waitFor(() => expect(pluginReads().length).toBeGreaterThan(1));
    await waitFor(() =>
      expect(row(view, "search").querySelector(".browse__installed")).toBeTruthy(),
    );
    expect(browseReads()).toEqual([false, true]);

    // The installed tab lists the package the install recorded.
    click(button(view, "Installed"));
    await waitFor(() => {
      const rows = [...view.container.querySelectorAll<HTMLElement>("[data-package]")];
      expect(rows.some((candidate) => candidate.textContent?.includes("search"))).toBe(true);
    });
  });

  it("says when the answer left packages out", async () => {
    space.browse = browseView([indexState()], [indexEntry({ name: "reports" })], true);
    const view = await boot();
    await openIntegrations(view);
    await openBrowse(view);

    const note = element<HTMLElement>(view, ".browse__truncated");
    expect(note.textContent).toContain(
      "Some packages are omitted. Search covers the packages shown.",
    );
    // The page still lists what the answer did carry.
    expect(row(view, "reports")).toBeTruthy();
  });

  it("shows a refused install on the preview page and keeps it open", async () => {
    space.refuse.plugin_install_index = new ProtocolError(
      "unavailable",
      "the index archive is gone",
    );
    const view = await boot();
    await openIntegrations(view);
    await openBrowse(view);

    click(rowButton(row(view, "search"), "Details"));
    await waitFor(() => expect(button(view, "Install")).toBeTruthy());
    click(button(view, "Install"));
    click(button(view, "Confirm"));

    await waitFor(() =>
      expect(
        view.container.querySelector("[data-package-detail] .banner--error")?.textContent,
      ).toContain("The Space cannot complete this request."),
    );
    // The page stays open, so the refusal reads beside what the package brings
    // and the Admin may try again.
    expect(view.container.querySelector("[data-browse-name]")).toBeNull();
    expect(button(view, "Install")).toBeTruthy();
  });

  it("states a package changed since the preview on the page, and pins its digest", async () => {
    space.refuse.plugin_install_index = new ProtocolError(
      "invalid_argument",
      "the package changed since it was previewed; review it again before installing",
    );
    const view = await boot();
    await openIntegrations(view);
    await openBrowse(view);

    click(rowButton(row(view, "search"), "Details"));
    await waitFor(() => expect(button(view, "Install")).toBeTruthy());
    const digest = previewFact(view, "Content digest");
    const source = previewFact(view, "Source");
    click(button(view, "Install"));
    click(button(view, "Confirm"));

    await waitFor(() =>
      expect(
        view.container.querySelector("[data-package-detail] .banner--error")?.textContent,
      ).toContain("The package changed since it was previewed. Review it again before installing."),
    );
    // The page stays open, so the Admin reads the changed package's next step
    // beside what the install would bring.
    expect(view.container.querySelector("[data-browse-name]")).toBeNull();
    expect(button(view, "Install")).toBeTruthy();

    // The confirmation pinned what the preview page showed.
    const install = space.frames.find((frame) => frame.name === "plugin_install_index");
    expect(install?.args).toEqual({
      index: readyIndex,
      name: "search",
      expected_digest: digest,
      expected_source: source,
    });
  });

  it("keeps a stale-preview refusal even when a matching package is installed", async () => {
    // The Space already holds this name and digest, so the installed list
    // matches the preview before the command. The Space refuses the stale
    // preview all the same, and a stated refusal is the answer: the copy in the
    // list must not close the page as if this install had succeeded.
    const reports = indexEntry({ name: "reports", version: "1.2.0" });
    const known = space.packages.find((entry) => entry.name === "reports");
    if (!known) throw new Error("the fake Space holds no reports package");
    space.indexPreviews[`${readyIndex} reports`] = indexPreview(reports, {
      digest: known.digest,
    });
    space.refuse.plugin_install_index = new ProtocolError(
      "invalid_argument",
      "the package's source changed since it was previewed; review it again before installing",
    );
    const view = await boot();
    await openIntegrations(view);
    await openBrowse(view);

    click(rowButton(row(view, "reports"), "Details"));
    await waitFor(() => expect(button(view, "Install")).toBeTruthy());
    click(button(view, "Install"));
    click(button(view, "Confirm"));

    await waitFor(() =>
      expect(
        view.container.querySelector("[data-package-detail] .banner--error")?.textContent,
      ).toContain("The package changed since it was previewed. Review it again before installing."),
    );
    // The page stays open with the refusal; the old copy is not this install.
    expect(view.container.querySelector("[data-package-detail]")).toBeTruthy();
    expect(view.container.querySelector("[data-browse-name]")).toBeNull();
    expect(button(view, "Install")).toBeTruthy();
  });

  it("closes the preview when an uncertain install was still recorded", async () => {
    // The Space recorded the package and the answer was lost on the way back:
    // the client stopped waiting, but the package was not the Space's before
    // the command and the installed list now holds the preview's digest and
    // source, so the install counts as done.
    space.lostIndexInstalls.set(
      "search",
      new ProtocolError("timeout", "The Space did not answer in time.", false),
    );
    const view = await boot();
    await openIntegrations(view);
    await openBrowse(view);
    const pluginReads = () => space.frames.filter((frame) => frame.name === "plugin_list");
    const reads = pluginReads().length;

    click(rowButton(row(view, "search"), "Details"));
    await waitFor(() => expect(button(view, "Install")).toBeTruthy());
    click(button(view, "Install"));
    click(button(view, "Confirm"));

    // The reconcile read shows the package the preview named, so the page
    // closes on Browse instead of reporting an error the record contradicts.
    await waitFor(() => expect(view.container.querySelector("[data-package-detail]")).toBeNull());
    await waitFor(() =>
      expect(row(view, "search").querySelector(".browse__installed")).toBeTruthy(),
    );
    expect(pluginReads().length).toBeGreaterThan(reads);
    expect(view.container.querySelector(".banner--error")).toBeNull();
    expect(view.container.querySelector(".library__tabs .is-active")?.textContent).toBe("Browse");
  });

  it("keeps an uncertain install open when another source recorded the bytes", async () => {
    // Another Admin installed identical bytes from another index while this
    // command's answer was lost: name and digest match the preview, but the
    // source does not, so the installed list is not proof of this install.
    space.indexInstallSource = "https://mirror.example.com/search";
    space.lostIndexInstalls.set(
      "search",
      new ProtocolError("timeout", "The Space did not answer in time.", false),
    );
    const view = await boot();
    await openIntegrations(view);
    await openBrowse(view);

    click(rowButton(row(view, "search"), "Details"));
    await waitFor(() => expect(button(view, "Install")).toBeTruthy());
    click(button(view, "Install"));
    click(button(view, "Confirm"));

    // The page keeps the preview and states what the client could not learn; a
    // matching digest from another source is not this install.
    await waitFor(() =>
      expect(
        view.container.querySelector("[data-package-detail] .banner--error")?.textContent,
      ).toContain("The client cannot reach this Space. Is it still running?"),
    );
    expect(view.container.querySelector("[data-package-detail]")).toBeTruthy();
    expect(space.packages.find((known) => known.name === "search")?.source).toBe(
      "https://mirror.example.com/search",
    );
  });

  it("does not reopen a preview whose answer lands after the Admin left Browse", async () => {
    const view = await boot();
    await openIntegrations(view);
    space.holdPreview();
    try {
      await openBrowse(view);
      click(rowButton(row(view, "reports"), "Details"));
      await waitFor(() => expect(space.asked).toContain("plugin_preview_index"));
      // The Admin leaves Browse while the package is still being read.
      click(button(view, "Installed"));
    } finally {
      space.releasePreview();
    }
    await drain();

    // The answer belongs to the opening the Admin left: no page opens, even
    // after coming back to the tab.
    expect(view.container.querySelector("[data-package-detail]")).toBeNull();
    click(button(view, "Browse"));
    await drain();
    expect(view.container.querySelector("[data-package-detail]")).toBeNull();
    expect(row(view, "reports")).toBeTruthy();
  });

  it("closes the preview page when the Admin loses the role", async () => {
    const view = await boot();
    await openIntegrations(view);
    await openBrowse(view);
    click(rowButton(row(view, "reports"), "Details"));
    await waitFor(() => expect(view.container.querySelector("[data-package-detail]")).toBeTruthy());
    const reads = space.asked.filter((name) => name === "plugin_browse").length;

    // The Space Owner demoted the reader; the directory answer takes the
    // reader's own role from the record's word.
    space.users = space.users.map((known) =>
      known.id === "u1" ? { ...known, role: "member" } : known,
    );
    record("neha.user.updated", { user: "u1", role: "member" });

    await waitFor(() => expect(view.container.querySelector("[data-package-detail]")).toBeNull());
    expect(view.container.querySelector(".library__tabs")).toBeNull();
    // A Member's page reads no indexes.
    expect(space.asked.filter((name) => name === "plugin_browse")).toHaveLength(reads);
  });
});
