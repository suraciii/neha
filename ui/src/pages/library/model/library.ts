// The library page's model: what the Integrations and Skills views read, the
// commands and reads they run, the sign-in a server connection polls, and the
// reads a record event asks for. The shell owns the route; the page owns
// everything behind it.
import type { Accessor } from "solid-js";
import { createEffect, createSignal, onCleanup } from "solid-js";
import type {
  Bot,
  IndexEntryView,
  InstalledPackage,
  McpServer,
  McpSignInState,
  PackageBrowseView,
  PackageView,
  Skill,
} from "@/shared/api/wire";
import { type Commands, ProtocolError } from "@/shared/api/ws";
import { t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";

// How often the page asks what became of a started browser sign-in, and how
// long it keeps asking: the Space forgets a sign-in after five minutes.
const SIGN_IN_POLL_MS = 1_000;
const SIGN_IN_WINDOW_MS = 5 * 60 * 1_000;
// Starting a sign-in discovers the provider's OAuth metadata, which may take
// longer than an ordinary command may wait.
const SIGN_IN_START_TIMEOUT_MS = 60_000;
// A browse reads every configured index and a preview fetches one index entry's
// archive; the Space gives each fetch a 30 second wait of its own, so the
// command's wait covers more than an ordinary command's.
const BROWSE_TIMEOUT_MS = 90_000;
const INDEX_PACKAGE_TIMEOUT_MS = 120_000;

// The SKILL.md document the Skills view's Add form describes: the two required
// frontmatter fields, then the instructions as the body.
function skillDocument(name: string, description: string, body: string): string {
  const instructions = body.trim();
  const suffix = instructions === "" ? "" : `\n${instructions}\n`;
  return `---\nname: ${JSON.stringify(name)}\ndescription: ${JSON.stringify(description)}\n---\n${suffix}`;
}

export type LibrarySection = "integrations" | "skills";

// What the shell hands the page: its transport, the section the route names,
// the account's role, the Bots the views list and toggle, a counter the shell
// raises when the record says a library changed, and a counter it raises on
// every opening of a library view.
export interface LibraryDeps {
  commands: Commands;
  section: Accessor<LibrarySection | null>;
  isAdmin: Accessor<boolean>;
  setBots: (bots: Bot[]) => void;
  events: Accessor<number>;
  openings: Accessor<number>;
}

export function createLibrary(deps: LibraryDeps) {
  const { commands, section, isAdmin, setBots } = deps;

  // What the Integrations and Skills views list. Each list is read when its
  // view is first opened, and again when the record says it changed.
  const [integrations, setIntegrations] = createSignal<McpServer[]>([]);
  const [packages, setPackages] = createSignal<InstalledPackage[]>([]);
  // The package page the Admin opened from the list, or null when the list is
  // on screen.
  const [packageDetail, setPackageDetail] = createSignal<PackageView | null>(null);
  // Which opening of the package page the reader is on. Every detail answer
  // carries the opening that asked for it, so one that lands after the reader
  // closed the page, left the view, or lost the role is dropped instead of
  // reopening what they left.
  let packageDetailToken = 0;
  // The package list the open page's answer was read beside. A page read is
  // newer than the list that was on screen when it was asked for, so its state
  // stands until the list reads itself again.
  let packageDetailList: InstalledPackage[] | null = null;
  // What the Integrations page shows: the list of installed packages, or the
  // Admin's Browse tab of the packages the Space's indexes offer. The default
  // stays the installed list, which every account reads.
  const [integrationsTab, setIntegrationsTab] = createSignal<"installed" | "browse">("installed");
  // The packages the indexes offered, or null before the tab's first read.
  const [browseView, setBrowseView] = createSignal<PackageBrowseView | null>(null);
  // The Browse tab's own wait and refusal. They stay apart from the installed
  // list's `libraryError`, so a refresh on one tab never reads as the other's.
  const [browseLoading, setBrowseLoading] = createSignal(false);
  const [browseError, setBrowseError] = createSignal<string | null>(null);
  // One browse entry's page, read before the install: the entry the Admin chose
  // and the package the preview answered with. Null while Browse is on screen.
  const [browsePreview, setBrowsePreview] = createSignal<{
    entry: IndexEntryView;
    view: PackageView;
  } | null>(null);
  // Which opening of the browse preview the reader is on, read the way
  // `packageDetailToken` is: an answer that lands after they left Browse, left
  // the view, or lost the role is dropped instead of reopening what they left.
  let browsePreviewToken = 0;
  // The browse list was read once, so selecting the tab again shows what the
  // record kept current until a Refresh reads it again.
  let browseLoaded = false;
  const [skills, setSkills] = createSignal<Skill[]>([]);
  // One library command or read is in flight.
  const [libraryBusy, setLibraryBusy] = createSignal(false);
  // What the Space refused, in the User's words: the views show it as one line.
  const [libraryError, setLibraryError] = createSignal<string | null>(null);
  // The URL of a sign-in whose window the browser would not open, so the view
  // can offer it as a link while the page keeps polling.
  const [signInFallback, setSignInFallback] = createSignal<string | null>(null);
  // How many library reads and commands are in flight, so one answer does not
  // reopen the controls another answer still holds.
  let libraryWork = 0;
  let libraryRefreshTimer: number | null = null;
  let libraryRefreshInFlight = false;
  let libraryRefreshAgain = false;
  // The page left the screen: an answer still on its way must not re-arm the
  // refresh it asked for, or a signed-out session would read again.
  let disposed = false;
  // The lists this page has read once. A view opens its lists the first time,
  // and later opens show what the record's events kept current.
  let integrationsLoaded = false;
  let packagesLoaded = false;
  let skillsLoaded = false;
  // A read of a list is already on its way, so opening the view again adds no
  // second read.
  let integrationsLoading = false;
  let skillsLoading = false;
  // The browser sign-ins this page polls while the Space has not settled them,
  // with the URL each was opened at and the window it was opened in.
  interface SignInWatch {
    timer: number;
    url: string;
    popup: Window | null;
  }
  const signInWatches = new Map<string, SignInWatch>();
  const signInAsking = new Set<string>();

  // A library view reads what it lists the first time it opens; later opens
  // show what the record kept current. The shell owns the route, so the page
  // follows the section it names, and every opening, repeated or not, clears a
  // refusal from an earlier visit the way the shell's own showView did.
  createEffect(
    () => ({ section: section(), opening: deps.openings() }),
    ({ section: next }) => {
      if (next === null) return;
      setLibraryError(null);
      if (next === "integrations") void loadIntegrations();
      else void loadSkills();
    },
  );

  // The record's library events ask the views to read their lists again.
  createEffect(
    () => deps.events(),
    (count, previous) => {
      if (previous !== undefined && count !== previous) queueLibraryRefresh();
    },
  );

  onCleanup(() => {
    disposed = true;
    libraryRefreshInFlight = false;
    libraryRefreshAgain = false;
    if (libraryRefreshTimer !== null) window.clearTimeout(libraryRefreshTimer);
    libraryRefreshTimer = null;
    for (const watch of signInWatches.values()) window.clearInterval(watch.timer);
    signInWatches.clear();
    signInAsking.clear();
    setSignInFallback(null);
  });

  function beginLibraryWork() {
    libraryWork += 1;
    setLibraryBusy(true);
  }

  function endLibraryWork() {
    libraryWork = Math.max(0, libraryWork - 1);
    if (libraryWork === 0) setLibraryBusy(false);
  }

  // The Space's MCP servers and, for the Admin, the packages it installed. A
  // non-Admin never asks for the packages: the Space refuses that read. The
  // view still groups the servers a package brought, under a neutral name.
  async function loadIntegrations(): Promise<void> {
    if (integrationsLoaded && (packagesLoaded || !isAdmin())) return;
    if (integrationsLoading) return;
    integrationsLoading = true;
    beginLibraryWork();
    setLibraryError(null);
    try {
      if (!integrationsLoaded) {
        const servers = await commands.command<McpServer[]>("mcp_list");
        setIntegrations(servers);
        integrationsLoaded = true;
      }
      if (isAdmin() && !packagesLoaded) {
        const installed = await commands.command<InstalledPackage[]>("plugin_list");
        setPackages(installed);
        packagesLoaded = true;
      }
    } catch (reason) {
      setLibraryError(messageFor(reason));
    } finally {
      integrationsLoading = false;
      endLibraryWork();
    }
  }

  // The skills the Space and the reader's Bots hold. The packages an Admin may
  // read come with them, so a skill a package brought can name it.
  async function loadSkills(): Promise<void> {
    if (skillsLoaded && (packagesLoaded || !isAdmin())) return;
    if (skillsLoading) return;
    skillsLoading = true;
    beginLibraryWork();
    setLibraryError(null);
    try {
      if (!skillsLoaded) {
        const listed = await commands.command<Skill[]>("skill_list", {});
        setSkills(listed);
        skillsLoaded = true;
      }
      if (isAdmin() && !packagesLoaded) {
        const installed = await commands.command<InstalledPackage[]>("plugin_list");
        setPackages(installed);
        packagesLoaded = true;
      }
    } catch (reason) {
      setLibraryError(messageFor(reason));
    } finally {
      skillsLoading = false;
      endLibraryWork();
    }
  }

  // Reads the packages the Space's indexes offer. The tab reads them once, when
  // the Admin first selects it, and a Refresh reads them again; the answer keeps
  // its own wait and refusal, so neither lands on the installed list's.
  async function loadBrowse(refresh: boolean): Promise<void> {
    if (!isAdmin()) return;
    if (!refresh && browseLoaded) return;
    if (browseLoading()) return;
    setBrowseLoading(true);
    setBrowseError(null);
    beginLibraryWork();
    try {
      const view = await commands.command<PackageBrowseView>(
        "plugin_browse",
        { refresh },
        BROWSE_TIMEOUT_MS,
      );
      // A read that lands after the reader lost the role speaks for an Admin
      // the reader is not any more; the browse lists are the Admin's.
      if (!isAdmin()) return;
      setBrowseView(view);
      browseLoaded = true;
    } catch (reason) {
      if (isAdmin()) setBrowseError(messageFor(reason));
    } finally {
      setBrowseLoading(false);
      endLibraryWork();
    }
  }

  // Selects one tab of the Integrations page. Browse reads its view the first
  // time it opens; the installed list reads when the view opens, as before.
  function selectIntegrationsTab(next: "installed" | "browse") {
    setIntegrationsTab(next);
    if (next === "browse") void loadBrowse(false);
  }

  // Reads the lists the views already hold: a list a User never opened is left
  // alone, so an event for it changes nothing until its view opens.
  async function refreshLibraries(): Promise<void> {
    if (!integrationsLoaded && !skillsLoaded) return;
    beginLibraryWork();
    try {
      const reads: Promise<void>[] = [];
      if (integrationsLoaded) {
        reads.push(
          commands.command<McpServer[]>("mcp_list").then((servers) => {
            setIntegrations(servers);
          }),
        );
        if (isAdmin()) {
          reads.push(
            commands.command<InstalledPackage[]>("plugin_list").then((installed) => {
              setPackages(installed);
              packagesLoaded = true;
            }),
          );
        }
      }
      if (skillsLoaded) {
        reads.push(
          commands.command<Skill[]>("skill_list", {}).then((listed) => {
            setSkills(listed);
          }),
        );
      }
      // Both views name Bots and toggle their servers and skills, so the Bots
      // are read with them. Each one is copied: a row keyed by its object must
      // see the server and skill lists the read replaced.
      reads.push(
        commands.command<Bot[]>("bot_list").then((listed) => {
          setBots(
            listed
              .map((bot) => ({ ...bot }))
              .sort((left, right) => left.id.localeCompare(right.id)),
          );
        }),
      );
      await Promise.all(reads);
    } catch (reason) {
      setLibraryError(messageFor(reason));
    } finally {
      endLibraryWork();
    }
  }

  // Coalesces the reads a burst of library events and command answers asks
  // for, so an event about a command the page just ran is one read, not two.
  // A request that lands while a read runs asks for one more read: its change
  // arrived after the answer the read was sent with.
  function queueLibraryRefresh(): void {
    if (disposed) return;
    if (libraryRefreshInFlight) {
      libraryRefreshAgain = true;
      return;
    }
    if (libraryRefreshTimer !== null) window.clearTimeout(libraryRefreshTimer);
    libraryRefreshTimer = window.setTimeout(() => {
      libraryRefreshTimer = null;
      libraryRefreshInFlight = true;
      void refreshLibraries().finally(() => {
        libraryRefreshInFlight = false;
        if (libraryRefreshAgain) {
          libraryRefreshAgain = false;
          queueLibraryRefresh();
        }
      });
    }, 50);
  }

  // Runs one library command. The views wait while it is in flight, a refusal
  // shows above the list it would have changed, and an accepted change is read
  // back from the Space after the record's own event has landed.
  async function libraryCommand(run: () => Promise<unknown>): Promise<void> {
    if (libraryBusy()) return;
    beginLibraryWork();
    setLibraryError(null);
    let accepted = false;
    try {
      await run();
      accepted = true;
    } catch (reason) {
      setLibraryError(messageFor(reason));
    } finally {
      endLibraryWork();
    }
    if (accepted) queueLibraryRefresh();
  }

  // Connects an MCP server. The token lives only in this call and the frame it
  // sends: it never enters a signal, a log, or the page after the answer.
  function addIntegration(input: {
    name: string;
    url: string;
    scope: "space" | "user";
    token: string;
  }): Promise<void> {
    const args: Record<string, unknown> = { name: input.name, url: input.url, scope: input.scope };
    if (input.token !== "") args.credential = input.token;
    return libraryCommand(() => commands.command("mcp_add", args));
  }

  function connectIntegration(server: string, token: string): Promise<void> {
    return libraryCommand(() => commands.command("mcp_connect", { server, credential: token }));
  }

  function removeIntegration(server: string): Promise<void> {
    return libraryCommand(() => commands.command("mcp_remove", { server }));
  }

  function setBotIntegration(bot: string, server: string, enabled: boolean): Promise<void> {
    return libraryCommand(() =>
      commands.command(enabled ? "bot_mcp_enable" : "bot_mcp_disable", { bot, server }),
    );
  }

  async function setPackageEnabled(plugin: string, enabled: boolean): Promise<void> {
    await libraryCommand(() =>
      commands.command(enabled ? "plugin_enable" : "plugin_disable", { plugin }),
    );
    // A refusal keeps its line; a package page open on this package reads the
    // state its own command just changed.
    if (libraryError() !== null) return;
    if (packageDetail()?.plugin === plugin) await openPackageDetail(plugin);
  }

  // Whether a detail answer still speaks about the page the reader is on: the
  // opening that asked for it is the current one, and the view and the Admin
  // role that made it a page both still stand.
  function packagePageCurrent(token: number): boolean {
    return token === packageDetailToken && section() === "integrations" && isAdmin();
  }

  // Opens one installed package's own page. The page re-reads the package when
  // it opens, so its facts are the ones the record and the pinned bytes hold
  // now.
  async function openPackageDetail(plugin: string): Promise<void> {
    if (libraryBusy()) return;
    const token = ++packageDetailToken;
    const listed = packages();
    beginLibraryWork();
    setLibraryError(null);
    try {
      const detail = await commands.command<PackageView>("plugin_detail", { plugin });
      if (!packagePageCurrent(token)) return;
      packageDetailList = listed;
      setPackageDetail(detail);
    } catch (reason) {
      if (packagePageCurrent(token)) setLibraryError(messageFor(reason));
    } finally {
      endLibraryWork();
    }
  }

  // Leaving the page drops a detail read still on its way: its answer speaks
  // about a page the reader is gone from.
  function closePackageDetail() {
    packageDetailToken += 1;
    setPackageDetail(null);
    setLibraryError(null);
  }

  // The page is the Admin's and belongs to the Integrations view: losing the
  // role or leaving the view closes it, and a detail read still on its way is
  // dropped rather than reopening what the reader left.
  createEffect(
    () => section() === "integrations" && isAdmin(),
    (onPage) => {
      if (onPage) return;
      packageDetailToken += 1;
      setPackageDetail(null);
    },
  );

  // The library views follow the record's events by reading their lists again;
  // an open page follows the list the same way instead of asking for itself
  // again: a package the list no longer holds closes it, and a state another
  // client changed shows on it. The rest of the page stays as the read gave it.
  createEffect(
    () => {
      const page = packageDetail();
      if (page === null) return null;
      const listed = packages();
      return {
        page,
        listed: listed.find((known) => known.plugin === page.plugin) ?? null,
        fresh: listed === packageDetailList,
      };
    },
    (followed) => {
      if (followed === null) return;
      if (followed.listed === null) {
        closePackageDetail();
        return;
      }
      // The page's own read is newer than the list beside it; the page keeps
      // what that read gave until the list reads itself again.
      if (followed.fresh) return;
      if (followed.listed.enabled !== followed.page.enabled) {
        setPackageDetail({ ...followed.page, enabled: followed.listed.enabled });
      }
    },
  );

  // The configured base URL an entry names. A browse answer states its index by
  // position, while the Space's commands name the URL the operator configured.
  function browseBase(entry: IndexEntryView): string | null {
    return browseView()?.indexes[entry.index]?.url ?? null;
  }

  // Whether a preview answer still speaks about the page the reader is on: the
  // opening that asked for it is the current one, and the view, the tab, and
  // the Admin role that made it a page all still stand.
  function browsePreviewCurrent(token: number): boolean {
    return (
      token === browsePreviewToken &&
      section() === "integrations" &&
      integrationsTab() === "browse" &&
      isAdmin()
    );
  }

  // Opens one browse entry's page. The page re-reads the package from its index,
  // so the Admin reads what the install would bring and from which index before
  // deciding.
  async function openBrowsePreview(entry: IndexEntryView): Promise<void> {
    if (libraryBusy()) return;
    const base = browseBase(entry);
    // An entry the current answer no longer names an index for cannot be read:
    // the list is stale, and the next Refresh reconciles it.
    if (base === null) return;
    const token = ++browsePreviewToken;
    beginLibraryWork();
    setBrowseError(null);
    try {
      const page = await commands.command<PackageView>(
        "plugin_preview_index",
        { index: base, name: entry.name },
        INDEX_PACKAGE_TIMEOUT_MS,
      );
      if (!browsePreviewCurrent(token)) return;
      setBrowsePreview({ entry, view: page });
    } catch (reason) {
      // The refusal lands on the page that asked for the read; a read whose
      // opening the reader left is dropped with it.
      if (browsePreviewCurrent(token)) setBrowseError(messageFor(reason));
    } finally {
      endLibraryWork();
    }
  }

  // Leaving the preview drops a read still on its way: its answer speaks about
  // a page the reader is gone from.
  function closeBrowsePreview() {
    browsePreviewToken += 1;
    setBrowsePreview(null);
    setBrowseError(null);
  }

  // What the preview page says about a refused install. A package whose bytes
  // or source changed since the preview is the one refusal whose own words name
  // the Admin's next step, so the page keeps their meaning; every other code
  // keeps the client's copy.
  function installRefusal(reason: unknown): string {
    if (
      reason instanceof ProtocolError &&
      reason.code === "invalid_argument" &&
      reason.message.includes("changed since it was previewed")
    ) {
      return t("package.install.changed");
    }
    return messageFor(reason);
  }

  // Installs the package the preview page shows, pinning the content digest and
  // source that page stated, so the Space installs exactly what the Admin read.
  // A stated refusal stays on the page; an answer the client never heard is
  // reconciled against the lists, because the Space may have finished the
  // install after the client stopped waiting.
  async function installBrowsePreview(): Promise<void> {
    const preview = browsePreview();
    if (preview === null || libraryBusy()) return;
    const base = browseBase(preview.entry);
    if (base === null) return;
    // Whether the Space held this exact package before the command: an already
    // installed copy must never be read as this install's success. The source
    // is part of what the preview pinned, so identical bytes from another index
    // are another package.
    const digest = preview.view.digest;
    const source = preview.view.source;
    const wasInstalled = packages().some(
      (known) =>
        known.name === preview.entry.name && known.digest === digest && known.source === source,
    );
    const token = browsePreviewToken;
    beginLibraryWork();
    setBrowseError(null);
    let failure: unknown = null;
    try {
      await commands.command(
        "plugin_install_index",
        {
          index: base,
          name: preview.entry.name,
          expected_digest: digest,
          expected_source: source,
        },
        INDEX_PACKAGE_TIMEOUT_MS,
      );
    } catch (reason) {
      failure = reason;
    } finally {
      endLibraryWork();
    }
    if (failure === null) {
      // The package is the Space's now: the preview page has nothing left to
      // say, the installed list gains the package, and Browse marks it as held.
      browsePreviewToken += 1;
      setBrowsePreview(null);
      await Promise.all([refreshLibraries(), loadBrowse(true)]);
      return;
    }
    // A refusal the Space stated is the whole answer: the page shows it, and
    // the lists are not read back into an install the Space did not report. An
    // older copy under the same name and digest may match.
    const uncertain = failure instanceof ProtocolError && failure.certain === false;
    if (!uncertain) {
      if (browsePreviewCurrent(token)) setBrowseError(installRefusal(failure));
      return;
    }
    // The outcome is unknown: read what the Space holds, and count the package
    // as installed only when it was not the Space's before the command and is
    // now, with the digest and source the preview pinned.
    await Promise.all([refreshLibraries(), loadBrowse(true)]);
    const installed = packages().some(
      (known) =>
        known.name === preview.entry.name && known.digest === digest && known.source === source,
    );
    if (!wasInstalled && installed) {
      browsePreviewToken += 1;
      setBrowsePreview(null);
      return;
    }
    // The install may still run, or it failed before recording anything: the
    // page keeps the Admin's preview and states what the client could not learn.
    if (browsePreviewCurrent(token)) setBrowseError(messageFor(failure));
  }

  // The preview page is the Admin's and belongs to Browse: losing the role, or
  // leaving Browse or the Integrations view, closes it, and a preview read still
  // on its way is dropped rather than reopening what the reader left.
  createEffect(
    () => section() === "integrations" && isAdmin() && integrationsTab() === "browse",
    (onBrowse) => {
      if (onBrowse) return;
      browsePreviewToken += 1;
      setBrowsePreview(null);
    },
  );

  // Adds a skill to the library the Add form names. The Space reads one
  // SKILL.md document, so the form's fields become its frontmatter and body.
  function addSkill(input: {
    name: string;
    description: string;
    body: string;
    bot: string | null;
    scripts: { name: string; content: string }[];
  }): Promise<void> {
    const document = skillDocument(input.name, input.description, input.body);
    const args =
      input.bot === null
        ? { library: "space", document, scripts: input.scripts }
        : { library: "bot", bot: input.bot, document, scripts: input.scripts };
    return libraryCommand(() => commands.command("skill_add", args));
  }

  function removeSkill(skill: string): Promise<void> {
    return libraryCommand(() => commands.command("skill_remove", { skill }));
  }

  function setBotSkill(bot: string, skill: string, enabled: boolean): Promise<void> {
    return libraryCommand(() =>
      commands.command(enabled ? "bot_skill_enable" : "bot_skill_disable", { bot, skill }),
    );
  }

  // Opens the blank window a browser sign-in will use. The click that starts
  // the sign-in is the browser's permission to open a window; that permission
  // is gone by the time the command's answer arrives, so the window is opened
  // before the command is sent.
  function openSignInWindow(): Window | null {
    try {
      const opened = window.open("about:blank", "_blank");
      if (opened) {
        // The page this window reaches later has no way back into this one.
        try {
          opened.opener = null;
        } catch {
          // A window that already navigated keeps its opener; nothing here can.
        }
      }
      return opened ?? null;
    } catch {
      return null;
    }
  }

  function closeSignInWindow(popup: Window | null): void {
    try {
      if (popup && !popup.closed) popup.close();
    } catch {
      // A window the browser already closed needs no second close.
    }
  }

  // Sends the sign-in's window where the Space said it goes, or keeps the URL
  // for the view when the window is blocked or already closed.
  function deliverSignInUrl(url: string, popup: Window | null): void {
    if (popup && !popup.closed) {
      try {
        popup.location.href = url;
        return;
      } catch {
        // A window this page cannot steer is one the view has to offer.
      }
    }
    setSignInFallback(url);
  }

  // Starts a browser sign-in, opens the URL the Space answers with, and polls
  // until the Space says what became of it. The answer's URL is the Space's own
  // bind address, which sets the Space's cookie and redirects to the provider:
  // the browser opens it as it is.
  function startSignIn(input: {
    name: string;
    url: string;
    scope: "space" | "user";
  }): Promise<void> {
    if (libraryBusy()) return Promise.resolve();
    // Opened before the answer, while the click still counts as permission.
    const popup = openSignInWindow();
    setSignInFallback(null);
    // An existing server keeps the name and address the Space connected; the
    // sign-in attaches a credential to it. A new server enters the record when
    // the sign-in finishes. Either way the scope is the one the form named,
    // and the Space refuses a scope this caller may not use.
    const existing = integrations().find(
      (server) => server.name === input.name && server.url === input.url,
    );
    const args = existing
      ? { server: existing.server, scope: input.scope }
      : { name: input.name, url: input.url, scope: input.scope };
    beginLibraryWork();
    setLibraryError(null);
    return (async () => {
      try {
        const started = await commands.command<{ sign_in: string; url: string }>(
          "mcp_sign_in_start",
          args,
          SIGN_IN_START_TIMEOUT_MS,
        );
        deliverSignInUrl(started.url, popup);
        watchSignIn(started.sign_in, started.url, popup);
      } catch (reason) {
        closeSignInWindow(popup);
        setLibraryError(messageFor(reason));
      } finally {
        endLibraryWork();
      }
    })();
  }

  // Polls one sign-in while the Space holds it pending. The Space forgets a
  // sign-in after five minutes, so the page stops asking then.
  function watchSignIn(signIn: string, url: string, popup: Window | null): void {
    stopSignIn(signIn);
    const deadline = Date.now() + SIGN_IN_WINDOW_MS;
    const timer = window.setInterval(() => {
      // A window the reader closed before the Space settled the sign-in leaves
      // the URL reachable from the list, and polling goes on.
      if (popup?.closed && signInFallback() !== url) setSignInFallback(url);
      if (signInAsking.has(signIn)) return;
      signInAsking.add(signIn);
      void (async () => {
        try {
          const status = await commands.command<McpSignInState>(
            "mcp_sign_in_status",
            { sign_in: signIn },
            10_000,
          );
          if (status.state === "pending") {
            if (Date.now() >= deadline) {
              settleSignIn(signIn, url);
              setLibraryError(t("error.generic"));
            }
            return;
          }
          settleSignIn(signIn, url);
          // The Space's reason is one of its own fixed sentences, never the
          // provider's text.
          if (status.state === "failed") setLibraryError(status.reason ?? t("error.generic"));
          queueLibraryRefresh();
        } catch (reason) {
          settleSignIn(signIn, url);
          setLibraryError(messageFor(reason));
        } finally {
          signInAsking.delete(signIn);
        }
      })();
    }, SIGN_IN_POLL_MS);
    signInWatches.set(signIn, { timer, url, popup });
  }

  // Stops polling one sign-in, and drops its fallback link when it is the one
  // on the page.
  function settleSignIn(signIn: string, url: string): void {
    stopSignIn(signIn);
    if (signInFallback() === url) setSignInFallback(null);
  }

  function stopSignIn(signIn: string) {
    const watch = signInWatches.get(signIn);
    if (!watch) return;
    window.clearInterval(watch.timer);
    signInWatches.delete(signIn);
  }

  return {
    integrations,
    packages,
    packageDetail,
    integrationsTab,
    browseView,
    browseLoading,
    browseError,
    browsePreview,
    skills,
    libraryBusy,
    libraryError,
    signInFallback,
    actions: {
      addIntegration,
      connectIntegration,
      removeIntegration,
      setBotIntegration,
      setPackageEnabled,
      openPackageDetail,
      closePackageDetail,
      selectIntegrationsTab,
      openBrowsePreview,
      closeBrowsePreview,
      installBrowsePreview,
      loadBrowse,
      addSkill,
      removeSkill,
      setBotSkill,
      startSignIn,
      clearError: () => setLibraryError(null),
    },
  };
}
