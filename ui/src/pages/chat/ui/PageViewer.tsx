// One Page over the Chat's main area: its current title and version, its HTML
// in a sandboxed frame, and the owner's rename, share, and delete controls.
// A wide viewport keeps the roster beside it; a phone keeps the full screen.
// The Chat stays mounted behind it, so closing the viewer returns to the same
// scroll, draft, and panels.

import { createEffect, createSignal, For, onCleanup, onSettled, Show } from "solid-js";
import type { Account, Commands, PageAccess, PageView, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import { createNarrowViewport } from "@/shared/lib/viewport";
import Icon from "@/shared/ui/Icon";
import PageHeader from "@/shared/ui/PageHeader";
import { pageContentUrl } from "../model/pages";
import "./PageViewer.css";

interface PageViewerProps {
  // The Page to open.
  page: string;
  commands: Commands;
  account: Account;
  // The Space's Users, so the owner may share the Page with one of them. The
  // owner is never offered, and the list names no Group.
  users: User[];
  // Moves when the record reports a Page change, so an open viewer reads the
  // Page again and closes when the reader may no longer read it.
  pageEvents: number;
  onClose: () => void;
}

type ShareKind = PageAccess["kind"];

export default function PageViewer(props: PageViewerProps) {
  const [view, setView] = createSignal<PageView | null>(null);
  const [unavailable, setUnavailable] = createSignal(false);
  // The newest read this viewer asked for; an older answer never lands over a
  // newer one, and an answer about a Page the reader lost access to closes the
  // viewer instead of showing the state before the change.
  let generation = 0;
  let shown = false;

  let root: HTMLDivElement | undefined;
  let titleInput: HTMLInputElement | undefined;
  let shareClose: HTMLButtonElement | undefined;
  let deleteClose: HTMLButtonElement | undefined;
  let shareDialog: HTMLElement | undefined;
  let deleteDialog: HTMLElement | undefined;
  let shareReturn: HTMLElement | null = null;
  let deleteReturn: HTMLElement | null = null;

  const [renaming, setRenaming] = createSignal(false);
  const [titleDraft, setTitleDraft] = createSignal("");
  const [renameError, setRenameError] = createSignal<string | null>(null);
  const [savingRename, setSavingRename] = createSignal(false);

  const [sharing, setSharing] = createSignal(false);
  const [shareKind, setShareKind] = createSignal<ShareKind>("owner_only");
  const [shareUsers, setShareUsers] = createSignal<string[]>([]);
  const [shareError, setShareError] = createSignal<string | null>(null);
  const [savingShare, setSavingShare] = createSignal(false);

  const [confirmingDelete, setConfirmingDelete] = createSignal(false);
  const [deleteError, setDeleteError] = createSignal<string | null>(null);
  const [deleting, setDeleting] = createSignal(false);

  createEffect(
    () => ({ page: props.page, events: props.pageEvents, commands: props.commands }),
    ({ page, commands }) => {
      const gen = ++generation;
      commands
        .command<PageView>("page_show", { page })
        .then((next) => {
          if (gen !== generation) return;
          // Only the Page this viewer opened is shown; a mismatched answer is
          // no answer at all.
          if (next.id !== page) {
            if (shown) {
              props.onClose();
              return;
            }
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
  // Chat, and Escape closes it through the client's keyboard layer.
  const back = () =>
    root?.querySelector<HTMLButtonElement>(".page-viewer__head .icon-btn") ?? undefined;
  onSettled(() => {
    back()?.focus();
    const remove = openShortcutLayer({ id: "page-viewer", close: closeTop });
    // The viewer covers its parent's other content: that content is inert
    // while the reader is open, while the Roster outside the parent is not.
    // Mark every covered sibling on the way up to `.main`: the Page viewer is
    // nested in the Chat pane, so the Computer panel beside that pane is
    // covered too. The Roster is outside `.main` and stays reachable.
    const main = root?.closest(".main");
    const covered: Element[] = [];
    let node: Element | null = root ?? null;
    while (node) {
      const parent = node.parentElement;
      if (!parent) break;
      for (const sibling of [...parent.children]) {
        if (sibling !== node) covered.push(sibling);
      }
      if (parent === main) break;
      node = parent;
    }
    for (const element of covered) element.setAttribute("inert", "");
    return () => {
      remove();
      for (const element of covered) element.removeAttribute("inert");
    };
  });
  // Only a phone viewer is modal; on a wide screen the Roster beside `.main`
  // must stay keyboard-reachable.
  const modal = createNarrowViewport();
  createEffect(
    () => modal(),
    (narrow) => {
      if (!narrow) return;
      return holdFocusIn({ panel: () => root, fallback: back });
    },
  );

  // A sharing or delete dialog is a modal of its own: the keyboard stays inside
  // it until it closes, then returns to the control that opened it.
  createEffect(
    () => sharing(),
    (open) => {
      if (!open) return;
      return holdFocusIn({ panel: () => shareDialog, fallback: () => shareClose });
    },
  );
  createEffect(
    () => confirmingDelete(),
    (open) => {
      if (!open) return;
      return holdFocusIn({ panel: () => deleteDialog, fallback: () => deleteClose });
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
  const shared = () => {
    const current = view();
    return current !== null && current.access.kind !== "owner_only";
  };
  // The people the owner may name: every User of the Space but the owner.
  const people = () => {
    const current = view();
    if (current === null) return [];
    return props.users.filter((known) => known.id !== current.owner);
  };
  const shareValid = () => shareKind() !== "people" || shareUsers().length > 0;

  function closeTop() {
    if (renaming()) {
      cancelRename();
      return;
    }
    if (sharing()) {
      // The Space is writing the choice: Escape waits for the answer, so a
      // dismissed surface can never hide an applied sharing change.
      if (!savingShare()) closeShare();
      return;
    }
    if (confirmingDelete()) {
      if (!deleting()) closeDelete();
      return;
    }
    props.onClose();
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
    setSavingRename(true);
    setRenameError(null);
    try {
      const next = await props.commands.command<PageView>("page_rename", {
        page: current.id,
        title,
      });
      shown = true;
      setView(next);
      setRenaming(false);
    } catch {
      setRenameError(t("page.rename.failed"));
    } finally {
      setSavingRename(false);
    }
  }

  function beginShare() {
    const current = view();
    if (current === null) return;
    shareReturn = document.activeElement as HTMLElement | null;
    setShareKind(current.access.kind);
    setShareUsers(current.access.kind === "people" ? [...current.access.users] : []);
    setShareError(null);
    setSharing(true);
    queueMicrotask(() => shareClose?.focus());
  }

  function closeShare() {
    setSharing(false);
    const target = shareReturn;
    shareReturn = null;
    queueMicrotask(() => target?.focus());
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
    // A Group Page starts with Group access, which no choice here names: Save
    // keeps it rather than silently narrowing the Page to its owner.
    if (kind === "group") return { kind: "group" };
    return { kind: "owner_only" };
  }

  async function saveSharing() {
    const current = view();
    if (current === null || !shareValid()) return;
    setSavingShare(true);
    setShareError(null);
    try {
      const next = await props.commands.command<PageView>("page_sharing", {
        page: current.id,
        access: chosenAccess(),
      });
      shown = true;
      setView(next);
      closeShare();
    } catch {
      setShareError(t("page.share.failed"));
    } finally {
      setSavingShare(false);
    }
  }

  function beginDelete() {
    if (view() === null) return;
    deleteReturn = document.activeElement as HTMLElement | null;
    setDeleteError(null);
    setConfirmingDelete(true);
    queueMicrotask(() => deleteClose?.focus());
  }

  function closeDelete() {
    setConfirmingDelete(false);
    const target = deleteReturn;
    deleteReturn = null;
    queueMicrotask(() => target?.focus());
  }

  async function deletePage() {
    const current = view();
    if (current === null) return;
    setDeleting(true);
    setDeleteError(null);
    try {
      await props.commands.command<{ page: string }>("page_delete", { page: current.id });
      props.onClose();
    } catch {
      setDeleteError(t("page.delete.failed"));
      setDeleting(false);
    }
  }

  return (
    <div
      class="page-viewer"
      ref={root}
      role="dialog"
      aria-modal={modal() ? "true" : undefined}
      aria-label={title()}
      data-page-viewer={props.page}
    >
      <PageHeader
        class="page-viewer__head"
        measure="wide"
        backLabel={t("common.back")}
        onBack={props.onClose}
        title={title()}
        actions={
          <Show when={owner() && !renaming()}>
            <div class="page-viewer__actions">
              <button
                class="page-viewer__action"
                type="button"
                aria-label={t("page.rename")}
                onClick={beginRename}
              >
                <Icon name="edit" size="sm" />
                <span class="page-viewer__action-label">{t("page.rename")}</span>
              </button>
              <button
                class="page-viewer__action"
                type="button"
                aria-label={t("page.share")}
                onClick={beginShare}
              >
                <Icon name="share" size="sm" />
                <span class="page-viewer__action-label">{t("page.share")}</span>
              </button>
              <button
                class="page-viewer__action page-viewer__action--danger"
                type="button"
                aria-label={t("page.delete")}
                onClick={beginDelete}
              >
                <Icon name="trash" size="sm" />
                <span class="page-viewer__action-label">{t("page.delete")}</span>
              </button>
            </div>
          </Show>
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
                    <span class="page-viewer__dot" aria-hidden="true">
                      ·
                    </span>
                    <span>{t(shared() ? "page.access.shared" : "page.access.owner_only")}</span>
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
              aria-label={t("page.rename.label")}
              value={titleDraft()}
              disabled={savingRename()}
              onInput={(event) => setTitleDraft(event.currentTarget.value)}
            />
            <button
              class="btn btn--primary"
              type="submit"
              disabled={savingRename() || titleDraft().trim() === ""}
            >
              {savingRename() ? t("common.working") : t("common.save")}
            </button>
            <button
              class="btn btn--quiet"
              type="button"
              disabled={savingRename()}
              onClick={cancelRename}
            >
              {t("common.cancel")}
            </button>
          </form>
        </Show>
      </PageHeader>

      <Show when={renameError()}>
        <p class="page-viewer__error banner banner--error" role="alert">
          {renameError()}
        </p>
      </Show>

      <div class="page-viewer__body">
        <Show
          when={view()}
          fallback={
            <div class="page-viewer__state" role="status">
              <Show when={unavailable()} fallback={<span>{t("page.loading")}</span>}>
                <Icon name="lock" size="md" />
                <p>{t("page.unavailable")}</p>
              </Show>
            </div>
          }
        >
          {(shownView) => (
            <iframe
              class="page-viewer__frame"
              src={pageContentUrl(shownView().id, shownView().current_version)}
              sandbox="allow-scripts"
              referrerpolicy="no-referrer"
              title={shownView().title}
            />
          )}
        </Show>

        <Show when={sharing()}>
          <div class="page-viewer__sheet">
            <section
              class="dialog page-share"
              role="dialog"
              aria-modal="true"
              aria-labelledby="page-share-title"
              ref={shareDialog}
            >
              <header class="dialog__head">
                <h2 class="dialog__title" id="page-share-title">
                  {t("page.share.title")}
                </h2>
                <button
                  class="dialog__close"
                  type="button"
                  ref={shareClose}
                  aria-label={t("common.close")}
                  onClick={closeShare}
                >
                  <Icon name="x" size="sm" />
                </button>
              </header>
              <div class="page-share__body">
                <div class="page-share__choices">
                  <label class="page-share__choice">
                    <input
                      type="radio"
                      name="page_access"
                      value="owner_only"
                      checked={shareKind() === "owner_only"}
                      disabled={savingShare()}
                      onChange={() => setShareKind("owner_only")}
                    />
                    <span class="page-share__label">{t("page.share.owner_only")}</span>
                    <span class="page-share__hint">{t("page.share.owner_only.hint")}</span>
                  </label>
                  <label class="page-share__choice">
                    <input
                      type="radio"
                      name="page_access"
                      value="people"
                      checked={shareKind() === "people"}
                      disabled={savingShare()}
                      onChange={() => setShareKind("people")}
                    />
                    <span class="page-share__label">{t("page.share.people")}</span>
                    <span class="page-share__hint">{t("page.share.people.hint")}</span>
                  </label>
                  <label class="page-share__choice">
                    <input
                      type="radio"
                      name="page_access"
                      value="space"
                      checked={shareKind() === "space"}
                      disabled={savingShare()}
                      onChange={() => setShareKind("space")}
                    />
                    <span class="page-share__label">{t("page.share.space")}</span>
                    <span class="page-share__hint">{t("page.share.space.hint")}</span>
                  </label>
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
                          <label class="check">
                            <input
                              type="checkbox"
                              name={`page_person_${user.id}`}
                              checked={shareUsers().includes(user.id)}
                              disabled={savingShare()}
                              onChange={() => togglePerson(user.id)}
                            />
                            <span>{user.display_name}</span>
                          </label>
                        )}
                      </For>
                    </div>
                  </Show>
                </Show>
                <Show when={shareError()}>
                  <p class="banner banner--error page-share__error" role="alert">
                    {shareError()}
                  </p>
                </Show>
              </div>
              <div class="page-share__foot">
                <button
                  class="btn btn--quiet"
                  type="button"
                  disabled={savingShare()}
                  onClick={closeShare}
                >
                  {t("common.cancel")}
                </button>
                <button
                  class="btn btn--primary"
                  type="button"
                  disabled={savingShare() || !shareValid()}
                  onClick={() => void saveSharing()}
                >
                  {savingShare() ? t("common.working") : t("common.save")}
                </button>
              </div>
            </section>
          </div>
        </Show>

        <Show when={confirmingDelete()}>
          <div class="page-viewer__sheet">
            <section
              class="dialog page-viewer__confirm"
              role="alertdialog"
              aria-modal="true"
              aria-labelledby="page-delete-title"
              aria-describedby="page-delete-text"
              ref={deleteDialog}
            >
              <header class="dialog__head">
                <h2 class="dialog__title" id="page-delete-title">
                  {t("page.delete.action")}
                </h2>
                <button
                  class="dialog__close"
                  type="button"
                  ref={deleteClose}
                  aria-label={t("common.close")}
                  onClick={closeDelete}
                >
                  <Icon name="x" size="sm" />
                </button>
              </header>
              <div class="page-delete__body">
                <p class="page-viewer__confirm-text" id="page-delete-text">
                  {t("page.delete.confirm")}
                </p>
                <Show when={deleteError()}>
                  <p class="banner banner--error" role="alert">
                    {deleteError()}
                  </p>
                </Show>
              </div>
              <div class="page-viewer__confirm-actions">
                <button
                  class="btn btn--quiet"
                  type="button"
                  disabled={deleting()}
                  onClick={closeDelete}
                >
                  {t("common.cancel")}
                </button>
                <button
                  class="btn btn--danger"
                  type="button"
                  disabled={deleting()}
                  onClick={() => void deletePage()}
                >
                  {deleting() ? t("common.working") : t("page.delete.action")}
                </button>
              </div>
            </section>
          </div>
        </Show>
      </div>
    </div>
  );
}
