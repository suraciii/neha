// One Page over the Chat's main area, or beside it on a wide viewport: its
// current title and version, its HTML in a sandboxed frame, and the owner's
// export, share, rename, and delete controls. A wide viewport keeps the
// roster beside it; a phone keeps the full screen. The Chat stays mounted
// behind or beside the viewer, so closing the viewer returns to the same
// scroll, draft, and panels.

import { createEffect, createSignal, For, onCleanup, onSettled, Show } from "solid-js";
import type {
  Account,
  BoardView,
  Commands,
  Group,
  PageAccess,
  PageView,
  ResolvedEntity,
  User,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { createWidgetLinkController, ENTITY_KIND_LABEL_KEYS } from "@/shared/lib/domain";
import {
  coverSiblingsOf,
  createNarrowViewport,
  holdFocusIn,
  openShortcutLayer,
  resolvedTheme,
  useModalLayer,
} from "@/shared/lib/interaction";
import { downloadPageHtml, pageContentUrl } from "@/shared/lib/navigation";
import ActionMenu from "@/shared/ui/ActionMenu";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import ConfirmDialog from "@/shared/ui/ConfirmDialog";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import { useEntityRefResolver } from "@/shared/ui/Markdown";
import PageHeader from "@/shared/ui/PageHeader";
import Radio from "@/shared/ui/Radio";
import WidgetLinkBar from "@/shared/ui/WidgetLinkBar";
import PageExportMenu from "./PageExportMenu";
import PagePrintLayer from "./PagePrintLayer";
import { publicLinkCommand, publicLinkOf } from "./publicLink";
import "./PageViewer.css";

interface PageViewerProps {
  // The Page to open.
  page: string;
  commands: Commands;
  account: Account;
  // The Space's Users, so the owner may share the Page with one of them. The
  // owner is never offered, and the list names no Group.
  users: User[];
  // The Groups the reader can see, so a Page shared through a Group names it
  // and offers its source Group as the share choice again.
  groups?: Group[];
  // The Boards the reader can see, so a Page shared through a Board names it.
  boards: BoardView[];
  // A one-person Local Deployment has nobody to share a Page with, so the
  // viewer drops its Share control and the access label in the meta line.
  soloLocal?: boolean;
  // Whether the Space serves public Pages, so the owner may offer a public
  // read-only link. A Space that does not, and a client that has not read
  // its bootstrap yet, show no public link at all.
  publicPagesEnabled?: boolean;
  // Moves when the record reports a Page change, so an open viewer reads the
  // Page again and closes when the reader may no longer read it.
  pageEvents: number;
  // Stands beside the Chat as a pane instead of covering it. The Chat keeps
  // its keyboard and scroll, and the viewer reads the Page again when the
  // record reports a change, so the two stay in step.
  docked?: boolean;
  // Whether another Page opened from a link swaps this viewer in place.
  // Defaults to false: an independent viewer awaits onClose() so its host
  // opens the target; only ChatView passes true to switch in place.
  switchPageInPlace?: boolean;
  // Cross-container targets that keep this viewer as the history step beneath
  // the target. Only ChatView opts in, and only for a Thread, Group, Bot, or
  // Board link; same-conversation overlays and every other host close first.
  keepOpenForNavigation?: (entity: ResolvedEntity) => boolean;
  onClose: () => void | Promise<void>;
}

type ShareKind = PageAccess["kind"];

// Rename and sharing answers are write results, so the Space leaves the
// owner's public link out of them. Keep the address already on screen until a
// later read says otherwise; revocation never takes this path.
function retainingPublicLink(current: PageView, next: PageView): PageView {
  return next.public_link === undefined ? { ...next, public_link: current.public_link } : next;
}

export default function PageViewer(props: PageViewerProps) {
  const entityResolver = useEntityRefResolver();
  const [view, setView] = createSignal<PageView | null>(null);
  const [unavailable, setUnavailable] = createSignal(false);
  // The newest read this viewer asked for; an older answer never lands over a
  // newer one, and an answer about a Page the reader lost access to closes the
  // viewer instead of showing the state before the change.
  let generation = 0;
  // Writes are scoped to the Page, not to each refresh of its record. A save
  // can emit an event that starts a newer read before its own answer arrives;
  // that read must not make the valid write look stale.
  let pageGeneration = 0;
  let shown = false;

  let root: HTMLDivElement | undefined;
  let titleInput: HTMLInputElement | undefined;
  let presentToggle: HTMLButtonElement | undefined;
  let presentExit: HTMLButtonElement | undefined;
  let frameRef: HTMLIFrameElement | undefined;

  const [renaming, setRenaming] = createSignal(false);
  const [titleDraft, setTitleDraft] = createSignal("");
  const [renameError, setRenameError] = createSignal<string | null>(null);
  const [savingRename, setSavingRename] = createSignal(false);

  const [sharing, setSharing] = createSignal(false);
  const [shareKind, setShareKind] = createSignal<ShareKind>("owner_only");
  const [shareUsers, setShareUsers] = createSignal<string[]>([]);
  const [shareError, setShareError] = createSignal<string | null>(null);
  const [savingShare, setSavingShare] = createSignal(false);
  // A live Member change can shrink the Space into a personal Local one while
  // Share is open: drop the dialog so its focus trap does not outlive it.
  createEffect(
    () => props.soloLocal === true && sharing(),
    (close) => {
      if (close) setSharing(false);
    },
  );

  const [confirmingDelete, setConfirmingDelete] = createSignal(false);
  const [deleteError, setDeleteError] = createSignal<string | null>(null);
  const [deleting, setDeleting] = createSignal(false);

  const [downloading, setDownloading] = createSignal(false);
  const [exportError, setExportError] = createSignal<string | null>(null);
  // The Page a print layer shows, fixed when the reader asked so a refresh
  // during printing never swaps the document under the print dialog.
  const [printJob, setPrintJob] = createSignal<{
    page: string;
    version: number;
    title: string;
  } | null>(null);
  const [linkBusy, setLinkBusy] = createSignal(false);
  const [linkError, setLinkError] = createSignal<string | null>(null);

  // Presentation covers the whole viewport with the Page alone. It is a
  // surface of its own above the viewer, so Escape leaves it before Escape
  // closes the viewer; the registration lives exactly as long as the mode.
  const [presenting, setPresenting] = createSignal(false);
  const linkController = createWidgetLinkController({
    resolver: () => entityResolver,
    beforeOpen: async (entity) => {
      if (presenting()) setPresenting(false);
      if (entity.kind === "page" && props.switchPageInPlace === true) return;
      if (props.keepOpenForNavigation?.(entity) === true) return;
      await props.onClose();
    },
  });
  const linkEntityLabel = () => {
    const current = linkController.pending();
    return current?.kind === "entity" ? t(ENTITY_KIND_LABEL_KEYS[current.target.kind]) : null;
  };
  onCleanup(() => linkController.dispose());

  function postTheme() {
    const target = frameRef?.contentWindow;
    if (!target) return;
    try {
      target.postMessage({ type: "neha-theme", theme: resolvedTheme() }, "*");
    } catch {
      // A frame that is still navigating has no document to receive the theme.
    }
  }

  createEffect(
    () => resolvedTheme(),
    () => {
      queueMicrotask(postTheme);
    },
  );

  createEffect(
    () => presenting(),
    (shownNow) => {
      if (!shownNow) return;
      return openShortcutLayer({ id: "page-viewer-present", close: exitPresenting });
    },
  );

  // Another Page takes over every piece of viewer state. In particular, a
  // failed read of B must show B's unavailable state rather than A's document,
  // editor, dialogs, or errors. The read effect below starts a new generation
  // after this reset; late reads and writes from A cannot land on B.
  createEffect(
    () => props.page,
    () => {
      generation += 1;
      pageGeneration += 1;
      shown = false;
      setView(null);
      setUnavailable(false);
      setRenaming(false);
      setTitleDraft("");
      setRenameError(null);
      setSavingRename(false);
      setSharing(false);
      setShareKind("owner_only");
      setShareUsers([]);
      setShareError(null);
      setSavingShare(false);
      setConfirmingDelete(false);
      setDeleteError(null);
      setDeleting(false);
      setDownloading(false);
      setExportError(null);
      setPrintJob(null);
      setLinkBusy(false);
      setLinkError(null);
      setPresenting(false);
      linkController.reset();
    },
  );

  onSettled(() => {
    if (typeof window === "undefined") return;
    const onMessage = (event: MessageEvent) => {
      const frame = frameRef;
      if (!frame?.contentWindow || event.source !== frame.contentWindow) return;
      const data = event.data as Record<string, unknown> | null;
      if (!data || typeof data !== "object") return;
      if (data.neha === "page-open-link") {
        linkController.handleLink(data.url);
      }
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  });

  createEffect(
    () => ({ page: props.page, events: props.pageEvents, commands: props.commands }),
    ({ page, commands }) => {
      const gen = ++generation;
      commands
        .command("page_show", { page })
        .then((next) => {
          if (gen !== generation) return;
          // Only the Page this viewer opened is shown; a mismatched answer is
          // no answer at all.
          if (next.id !== page) {
            if (shown) {
              props.onClose();
              return;
            }
            setView(null);
            setUnavailable(true);
            return;
          }
          shown = true;
          setView(next);
          setUnavailable(false);
        })
        .catch(() => {
          if (gen !== generation) return;
          // Access was revoked or the Page went away while it was open: the
          // viewer closes and loads nothing. A Page the reader never could read
          // shows one generic state, which says nothing about whether it exists.
          if (shown) {
            props.onClose();
            return;
          }
          setView(null);
          setUnavailable(true);
        });
    },
  );

  // The document's own controls take the keyboard while the viewer covers the
  // Chat, and Escape closes it through the client's keyboard layer. The layer
  // registers once, for as long as the viewer is open, so a dialog or menu
  // that opens above it keeps its place there.
  let closeButton: HTMLButtonElement | undefined;
  const back = () => closeButton;
  const modal = createNarrowViewport();
  // A phone viewer, and the presentation on any viewport, is modal; a wide
  // overlay and a docked pane leave the Roster keyboard-reachable.
  const holdsKeyboard = () => modal() || presenting();
  // A docked pane stands beside the Chat and keeps it usable; a covering
  // viewer (phone, presentation, or a non-docked overlay) registers the same
  // shared layer as a dialog so the stream behind it is not reported shown.
  useModalLayer(() => props.docked !== true || presenting());
  onSettled(() => {
    back()?.focus();
    return openShortcutLayer({
      id: "page-viewer",
      close: closeTop,
      // A docked pane stands beside the Chat and keeps it usable; only a
      // covering viewer (phone, presentation, or a non-docked overlay) takes
      // the keyboard away from the Chat's cards.
      covers: () => props.docked !== true || presenting(),
      owner: () => root ?? null,
    });
  });
  // Only a viewer that covers the Chat makes what it covers inert. A docked
  // pane leaves the Chat usable until presentation turns it into a full-screen
  // cover; leaving presentation restores the pane's non-inert geometry.
  createEffect(
    () => props.docked !== true || presenting(),
    (covers) => {
      if (!covers) return;
      return coverSiblingsOf(root);
    },
  );
  createEffect(
    // A sharing, delete, or print dialog is a modal of its own: while one is
    // open the DialogShell or the layer holds the keyboard, and the viewer
    // must not pull it back.
    () => holdsKeyboard() && !sharing() && !confirmingDelete(),
    (held) => {
      if (!held) return;
      return holdFocusIn({ panel: () => root, fallback: presentExitOrBack });
    },
  );

  // A rename starts from the title on screen and puts the caret in its field.
  createEffect(
    () => renaming(),
    (isRenaming) => {
      if (!isRenaming) return;
      queueMicrotask(() => {
        titleInput?.focus();
        titleInput?.select();
      });
    },
  );

  const title = () => {
    const current = view();
    if (current !== null) return current.title;
    return unavailable() ? t("page.unavailable") : t("page.loading");
  };
  const owner = () => {
    const current = view();
    return current !== null && current.owner === props.account.id;
  };
  // The Board a Page was authored in, when this reader can still open it. A
  // Page's `chat` is the Board's identifier, so the same Page names its Board
  // without another read.
  const boardOfPage = () => {
    const current = view();
    if (current === null) return null;
    return props.boards.find((board) => board.board === current.chat) ?? null;
  };
  // The Group a Page was authored in, when this reader can still open it. A
  // Page's `chat` is the Group's identifier, so the same Page names its Group
  // without another read.
  const groupOfPage = () => {
    const current = view();
    if (current === null) return null;
    return (props.groups ?? []).find((group) => group.id === current.chat) ?? null;
  };
  const accessLabel = () => {
    const current = view();
    if (current === null || current.access.kind === "owner_only") {
      return t("page.access.owner_only");
    }
    if (current.access.kind === "board") {
      const board = boardOfPage();
      return board === null
        ? t("page.access.board")
        : t("page.access.boardNamed", { name: board.name });
    }
    if (current.access.kind === "group") {
      const group = groupOfPage();
      return group === null
        ? t("page.access.group")
        : t("page.access.groupNamed", { name: group.name });
    }
    return t("page.access.shared");
  };
  // The people the owner may name: every User of the Space but the owner.
  const people = () => {
    const current = view();
    if (current === null) return [];
    return props.users.filter((known) => known.id !== current.owner);
  };
  const shareValid = () => shareKind() !== "people" || shareUsers().length > 0;
  // The public link a Page carries, read through the shape the Space answers.
  const publicLink = () => publicLinkOf(view());
  const exportLabel = () =>
    owner()
      ? props.soloLocal === true
        ? t("page.export")
        : t("page.shareExport")
      : t("page.export");
  const exportIcon = () =>
    owner() ? (props.soloLocal === true ? "download" : "share") : "download";

  function closeTop() {
    if (renaming()) {
      cancelRename();
      return;
    }
    // An open Share or Delete dialog registers its own layer above this one,
    // and so does the presentation, so this Escape only ever closes the
    // viewer itself.
    props.onClose();
  }

  function presentExitOrBack() {
    return presenting() ? presentExit : back();
  }

  // Presentation hides the viewer's own head for the Page alone; its one
  // floating control is where the keyboard starts and returns.
  function enterPresenting() {
    if (presenting()) return;
    setPresenting(true);
    queueMicrotask(() => presentExit?.focus());
  }

  function exitPresenting() {
    if (!presenting()) return;
    setPresenting(false);
    queueMicrotask(() => presentToggle?.focus());
  }

  function beginRename() {
    const current = view();
    if (current === null) return;
    setTitleDraft(current.title);
    setRenameError(null);
    setRenaming(true);
  }

  function cancelRename() {
    setRenaming(false);
    setRenameError(null);
  }

  async function saveRename(event: SubmitEvent) {
    event.preventDefault();
    const current = view();
    if (current === null) return;
    const title = titleDraft().trim();
    if (title === "" || title === current.title) {
      setRenaming(false);
      return;
    }
    const gen = pageGeneration;
    const id = current.id;
    setSavingRename(true);
    setRenameError(null);
    try {
      const next = await props.commands.command("page_rename", {
        page: id,
        title,
      });
      if (gen !== pageGeneration || id !== props.page || next.id !== id) return;
      shown = true;
      setView(retainingPublicLink(current, next));
      setRenaming(false);
    } catch {
      if (gen !== pageGeneration || id !== props.page) return;
      setRenameError(t("page.rename.failed"));
    } finally {
      if (gen === pageGeneration) setSavingRename(false);
    }
  }

  function beginShare() {
    const current = view();
    if (current === null) return;
    setShareKind(current.access.kind);
    setShareUsers(current.access.kind === "people" ? [...current.access.users] : []);
    setShareError(null);
    setSharing(true);
  }

  function closeShare() {
    setSharing(false);
  }

  function togglePerson(id: string) {
    setShareUsers((current) =>
      current.includes(id) ? current.filter((known) => known !== id) : [...current, id],
    );
  }

  function chosenAccess(): PageAccess {
    const kind = shareKind();
    if (kind === "people") return { kind: "people", users: [...shareUsers()].sort() };
    if (kind === "space") return { kind: "space" };
    // A Group Page follows its source Group's Grants; the choice restores that
    // audience rather than naming a different Group.
    if (kind === "group") return { kind: "group" };
    // A Board Page follows the Board's Grants; the Page's own Board is the one
    // sharing it, so the choice is a Board grant rather than a new share.
    if (kind === "board") return { kind: "board" };
    return { kind: "owner_only" };
  }

  async function saveSharing() {
    const current = view();
    if (current === null || !shareValid()) return;
    const gen = pageGeneration;
    const id = current.id;
    setSavingShare(true);
    setShareError(null);
    try {
      const next = await props.commands.command("page_sharing", {
        page: id,
        access: chosenAccess(),
      });
      if (gen !== pageGeneration || id !== props.page || next.id !== id) return;
      shown = true;
      setView(retainingPublicLink(current, next));
      closeShare();
    } catch {
      if (gen !== pageGeneration || id !== props.page) return;
      setShareError(t("page.share.failed"));
    } finally {
      if (gen === pageGeneration) setSavingShare(false);
    }
  }

  function beginDelete() {
    if (view() === null) return;
    setDeleteError(null);
    setConfirmingDelete(true);
  }

  function closeDelete() {
    setConfirmingDelete(false);
  }

  async function deletePage() {
    const current = view();
    if (current === null) return;
    const gen = pageGeneration;
    const id = current.id;
    setDeleting(true);
    setDeleteError(null);
    try {
      await props.commands.command("page_delete", { page: id });
      if (gen !== pageGeneration || id !== props.page) return;
      props.onClose();
    } catch {
      if (gen !== pageGeneration || id !== props.page) return;
      setDeleteError(t("page.delete.failed"));
      setDeleting(false);
    }
  }

  // The Page's current HTML as a file. A reader who may open the Page may
  // download it, whatever the Page's ownership history says; a refusal shows
  // in the viewer's own banner once the popover has closed.
  async function download() {
    const current = view();
    if (current === null || downloading()) return;
    const gen = pageGeneration;
    const id = current.id;
    setDownloading(true);
    setExportError(null);
    try {
      await downloadPageHtml(id, current.current_version, current.title);
    } catch {
      if (gen !== pageGeneration || id !== props.page) return;
      setExportError(t("page.export.download.failed"));
    } finally {
      if (gen === pageGeneration) setDownloading(false);
    }
  }

  function beginPrint() {
    const current = view();
    if (current === null || printJob() !== null) return;
    setExportError(null);
    setPrintJob({
      page: current.id,
      version: current.current_version,
      title: current.title,
    });
  }

  // Turns the Page's public link on or off, then reads the Page again. The
  // write's own answer carries no link: the Space keeps the address out of
  // every stored answer, and only the Page as it reads now names the link
  // the Space made. A refusal of either step stays in the popover beside the
  // control.
  async function writePublicLink(name: "page_public_link_enable" | "page_public_link_revoke") {
    const current = view();
    if (current === null || linkBusy()) return;
    const gen = pageGeneration;
    const id = current.id;
    setLinkBusy(true);
    setLinkError(null);
    try {
      const written = await publicLinkCommand(props.commands)(name, { page: id });
      if (gen !== pageGeneration || id !== props.page || written.id !== id) return;
      const next = await props.commands.command("page_show", { page: id });
      if (gen !== pageGeneration || id !== props.page || next.id !== id) return;
      shown = true;
      setView(next);
    } catch {
      if (gen !== pageGeneration || id !== props.page) return;
      setLinkError(t("page.link.failed"));
    } finally {
      if (gen === pageGeneration) setLinkBusy(false);
    }
  }

  // The phone's focus trap accepts the popovers this viewer opens: the
  // marker names the viewer as their owner.
  return (
    <div
      id={props.docked === true ? "page-viewer-pane" : undefined}
      class={`page-viewer${props.docked === true ? " page-viewer--docked" : ""}${
        presenting() ? " page-viewer--presenting" : ""
      }`}
      ref={root}
      // A docked pane is a dialog that is not modal: the Chat beside it stays
      // in the keyboard's reach, and nothing under it is made inert.
      role="dialog"
      aria-modal={holdsKeyboard() ? "true" : undefined}
      aria-label={title()}
      data-page-viewer={props.page}
      data-focus-owner={modal() ? "page-viewer" : undefined}
    >
      <PageHeader
        class="page-viewer__head"
        measure="wide"
        backLabel={t("common.back")}
        backRef={(element) => {
          closeButton = element;
        }}
        onBack={props.docked === true ? undefined : props.onClose}
        title={title()}
        actions={
          <>
            <Show when={view() && !renaming()}>
              <div class="page-viewer__actions">
                <PageExportMenu
                  label={exportLabel()}
                  icon={exportIcon()}
                  owner={owner()}
                  canShare={props.soloLocal !== true}
                  publicPagesEnabled={props.publicPagesEnabled === true}
                  accessLabel={accessLabel()}
                  link={publicLink()}
                  downloading={downloading()}
                  linkBusy={linkBusy()}
                  linkError={linkError()}
                  onDownload={() => void download()}
                  onPrint={beginPrint}
                  onShare={beginShare}
                  onEnableLink={() => void writePublicLink("page_public_link_enable")}
                  onRevokeLink={() => writePublicLink("page_public_link_revoke")}
                />
                <IconButton
                  ref={(element) => {
                    presentToggle = element;
                  }}
                  icon="expand"
                  label={t("chat.card.fullscreen.enter")}
                  class="page-viewer__action"
                  onClick={enterPresenting}
                />
                <Show when={owner()}>
                  <ActionMenu
                    label={t("page.more")}
                    actionClass="page-viewer__action"
                    items={[
                      { label: t("page.rename"), icon: "edit", onSelect: beginRename },
                      {
                        label: t("page.delete"),
                        icon: "trash",
                        danger: true,
                        onSelect: beginDelete,
                      },
                    ]}
                  />
                </Show>
              </div>
            </Show>
            <Show when={props.docked === true}>
              <IconButton
                ref={(element) => {
                  closeButton = element;
                }}
                icon="x"
                label={t("common.close")}
                class="page-viewer__close"
                onClick={props.onClose}
              />
            </Show>
          </>
        }
      >
        {/* The rename field takes the title's place while the owner edits it;
            the meta line names the Page the viewer currently holds. */}
        <Show
          when={renaming()}
          fallback={
            <p class="page-viewer__meta">
              <span>{t("page.kind")}</span>
              <Show when={view()}>
                {(shownView) => (
                  <>
                    <span class="page-viewer__dot" aria-hidden="true">
                      ·
                    </span>
                    <span>{t("page.version", { version: shownView().current_version })}</span>
                    <Show when={!props.soloLocal}>
                      <span class="page-viewer__dot" aria-hidden="true">
                        ·
                      </span>
                      <span>{t("page.meta.scope", { access: accessLabel() })}</span>
                      {/* The Space only reports the public link to the Page's
                          owner, so another reader must not read a missing
                          value as "public link off". */}
                      <Show when={owner()}>
                        <span class="page-viewer__dot" aria-hidden="true">
                          ·
                        </span>
                        <span>
                          {t(publicLink() ? "page.meta.publicOn" : "page.meta.publicOff")}
                        </span>
                      </Show>
                    </Show>
                  </>
                )}
              </Show>
            </p>
          }
        >
          <form class="page-viewer__rename" onSubmit={(event) => void saveRename(event)}>
            <input
              class="input page-viewer__title-input"
              ref={titleInput}
              name="page_title"
              type="text"
              aria-label={t("page.rename.label")}
              value={titleDraft()}
              disabled={savingRename()}
              onInput={(event) => setTitleDraft(event.currentTarget.value)}
            />
            <Button disabled={savingRename()} onClick={cancelRename}>
              {t("common.cancel")}
            </Button>
            <Button
              variant="primary"
              type="submit"
              disabled={savingRename() || titleDraft().trim() === ""}
            >
              {savingRename() ? t("common.working") : t("common.save")}
            </Button>
          </form>
        </Show>
      </PageHeader>

      <Show when={exportError() ?? renameError()}>
        {(message) => (
          <Banner tone="error" class="page-viewer__error">
            {message()}
          </Banner>
        )}
      </Show>

      <div class="page-viewer__body">
        <Show
          when={view()}
          fallback={
            <div class="page-viewer__state" role="status">
              <Show when={unavailable()} fallback={<span>{t("page.loading")}</span>}>
                <Icon name="lock" size="sm" />
                <p>{t("page.unavailable")}</p>
              </Show>
            </div>
          }
        >
          {(shownView) => (
            <iframe
              ref={(element) => {
                frameRef = element;
              }}
              class="page-viewer__frame"
              src={pageContentUrl(shownView().id, shownView().current_version)}
              sandbox="allow-scripts"
              referrerpolicy="no-referrer"
              title={shownView().title}
              onLoad={postTheme}
            />
          )}
        </Show>

        {/* Presentation keeps one floating way out over the Page. */}
        <Show when={presenting()}>
          <IconButton
            ref={(element) => {
              presentExit = element;
            }}
            icon="collapse"
            label={t("chat.card.fullscreen.exit")}
            variant="quiet"
            shape="circle"
            class="page-viewer__present-exit"
            onClick={exitPresenting}
          />
        </Show>

        <Show when={printJob()}>
          {(job) => (
            <PagePrintLayer
              page={job().page}
              version={job().version}
              title={job().title}
              onClose={() => setPrintJob(null)}
              onFailure={(message) => {
                setPrintJob(null);
                setExportError(message);
              }}
            />
          )}
        </Show>

        <Show when={!props.soloLocal && sharing()}>
          <DialogShell
            size="md"
            class="page-share"
            title={t("page.share.title")}
            closeLabel={t("common.close")}
            busy={savingShare()}
            onClose={closeShare}
            footer={{
              cancel: {
                label: t("common.cancel"),
                onClick: closeShare,
                disabled: savingShare(),
              },
              confirm: {
                label: savingShare() ? t("common.working") : t("common.save"),
                disabled: savingShare() || !shareValid(),
                onClick: () => void saveSharing(),
              },
            }}
          >
            <div class="page-share__body">
              <Show when={publicLink() !== null}>
                <p class="page-share__public-note" role="note">
                  {t("page.share.publicNote")}
                </p>
              </Show>
              <div class="page-share__choices">
                <Show when={groupOfPage() !== null || shareKind() === "group"}>
                  <Radio
                    name="page_access"
                    value="group"
                    class="page-share__choice"
                    checked={shareKind() === "group"}
                    disabled={savingShare()}
                    onChange={() => setShareKind("group")}
                  >
                    <span class="page-share__label">{t("page.share.group")}</span>
                    <span class="page-share__hint">
                      {groupOfPage() === null
                        ? t("page.share.group.hint")
                        : t("page.share.group.hintNamed", { name: groupOfPage()?.name ?? "" })}
                    </span>
                  </Radio>
                </Show>
                <Show when={boardOfPage() !== null || shareKind() === "board"}>
                  <Radio
                    name="page_access"
                    value="board"
                    class="page-share__choice"
                    checked={shareKind() === "board"}
                    disabled={savingShare()}
                    onChange={() => setShareKind("board")}
                  >
                    <span class="page-share__label">{t("page.share.board")}</span>
                    <span class="page-share__hint">
                      {boardOfPage() === null
                        ? t("page.share.board.hint")
                        : t("page.share.board.hintNamed", { name: boardOfPage()?.name ?? "" })}
                    </span>
                  </Radio>
                </Show>
                <Radio
                  name="page_access"
                  value="owner_only"
                  class="page-share__choice"
                  checked={shareKind() === "owner_only"}
                  disabled={savingShare()}
                  onChange={() => setShareKind("owner_only")}
                >
                  <span class="page-share__label">{t("page.share.owner_only")}</span>
                  <span class="page-share__hint">{t("page.share.owner_only.hint")}</span>
                </Radio>
                <Radio
                  name="page_access"
                  value="people"
                  class="page-share__choice"
                  checked={shareKind() === "people"}
                  disabled={savingShare()}
                  onChange={() => setShareKind("people")}
                >
                  <span class="page-share__label">{t("page.share.people")}</span>
                  <span class="page-share__hint">{t("page.share.people.hint")}</span>
                </Radio>
                <Radio
                  name="page_access"
                  value="space"
                  class="page-share__choice"
                  checked={shareKind() === "space"}
                  disabled={savingShare()}
                  onChange={() => setShareKind("space")}
                >
                  <span class="page-share__label">{t("page.share.space")}</span>
                  <span class="page-share__hint">{t("page.share.space.hint")}</span>
                </Radio>
              </div>
              <Show when={shareKind() === "people"}>
                <Show
                  when={people().length > 0}
                  fallback={<p class="rows__empty">{t("page.share.people.empty")}</p>}
                >
                  <div class="page-share__people">
                    <span class="field__label">{t("page.share.people.pick")}</span>
                    <For each={people()}>
                      {(user) => (
                        <Checkbox
                          name={`page_person_${user.id}`}
                          checked={shareUsers().includes(user.id)}
                          disabled={savingShare()}
                          onChange={() => togglePerson(user.id)}
                        >
                          <span>{user.display_name}</span>
                        </Checkbox>
                      )}
                    </For>
                  </div>
                </Show>
              </Show>
              <Show when={shareError()}>
                <Banner tone="error" class="page-share__error">
                  {shareError()}
                </Banner>
              </Show>
            </div>
          </DialogShell>
        </Show>

        <Show when={confirmingDelete()}>
          <ConfirmDialog
            size="sm"
            class="page-viewer__confirm"
            describedBy="page-delete-text"
            title={t("page.delete.action")}
            closeLabel={t("common.close")}
            cancelLabel={t("common.cancel")}
            confirmLabel={deleting() ? t("common.working") : t("page.delete.action")}
            busy={deleting()}
            tone="danger"
            error={deleteError() ?? undefined}
            onCancel={closeDelete}
            onConfirm={() => void deletePage()}
          >
            <div class="page-delete__body">
              <p class="page-viewer__confirm-text" id="page-delete-text">
                {t("page.delete.confirm")}
              </p>
            </div>
          </ConfirmDialog>
        </Show>
      </div>
      <WidgetLinkBar
        pending={linkController.pending()}
        notice={linkController.unavailable() ? t("widget.openLink.unavailable") : null}
        entityLabel={linkEntityLabel()}
        labels={{
          get title() {
            return t("widget.openLink.title");
          },
          get open() {
            return t("widget.openLink.open");
          },
          get dismiss() {
            return t("widget.propose.dismiss");
          },
        }}
        onConfirmEntity={linkController.confirmEntity}
        onOpenExternal={linkController.dismiss}
        onDismiss={linkController.dismiss}
      />
    </div>
  );
}
