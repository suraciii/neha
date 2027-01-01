import { createEffect, createSignal, onCleanup, Show, untrack } from "solid-js";
import { createDiagramLightbox } from "@/entities/file";
import type { Account, BoardView, Bot, CanvasView, Commands, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import { canPostBoard } from "@/shared/lib/domain";
import { dateTimeLabel } from "@/shared/lib/format";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import { Textarea } from "@/shared/ui/Field";
import IconButton from "@/shared/ui/IconButton";
import Markdown from "@/shared/ui/Markdown";
import { LoadingState } from "@/shared/ui/Spinner";
import { boardCommandError, canvasRevision, isCanvasConflict } from "../model/errors";
import "./BoardCanvas.css";

// The Board's single shared Markdown Canvas. Every write names the revision
// the reader saw, so a save that lost the race keeps the reader's draft and
// says how far behind it is instead of overwriting newer text.
interface BoardCanvasProps {
  board: BoardView;
  account: Account;
  users: User[];
  bots: Bot[];
  commands: Commands;
  onCanvasSaved?: (canvas: CanvasView) => void;
}

interface CanvasDraft {
  draft: string;
  baseRevision: number;
}

// Unsaved Canvas text survives a tab switch or remount for the page session.
// The key keeps each Account's drafts apart from every other Account's, and
// each Board's from every other Board's. Saves still name the revision the
// reader saw, so a stale draft never overwrites a newer Canvas.
const drafts = new Map<string, CanvasDraft>();

function draftKey(account: string, board: string): string {
  return `${account}\u0000${board}`;
}

/** Forgets every in-memory Canvas draft; tests use this between cases. */
export function clearBoardCanvasDrafts(): void {
  drafts.clear();
}

export default function BoardCanvas(props: BoardCanvasProps) {
  const diagramLightbox = createDiagramLightbox();
  const [confirmed, setConfirmed] = createSignal<CanvasView | null>(
    untrack(() => props.board.canvas ?? null),
  );
  const [editing, setEditing] = createSignal(false);
  const [draft, setDraft] = createSignal("");
  const [baseRevision, setBaseRevision] = createSignal(0);
  const [saving, setSaving] = createSignal(false);
  const [saveError, setSaveError] = createSignal<string | null>(null);
  const [conflict, setConflict] = createSignal<number | null>(null);
  const [reloading, setReloading] = createSignal(false);
  const [loadError, setLoadError] = createSignal<string | null>(null);

  let shownKey: string | null = null;
  let loadGeneration = 0;
  let saveGeneration = 0;
  let disposed = false;

  onCleanup(() => {
    disposed = true;
    loadGeneration += 1;
    saveGeneration += 1;
    if (shownKey !== null) {
      const keep = untrack(editing) && untrack(dirty) && untrack(writable);
      if (keep) {
        drafts.set(shownKey, {
          draft: untrack(draft),
          baseRevision: untrack(baseRevision),
        });
      } else {
        drafts.delete(shownKey);
      }
    }
  });

  const writable = () => canPostBoard(props.board, props.account) && !props.board.archived;
  const content = () => confirmed()?.content.trim() ?? "";
  const dirty = () => draft() !== (confirmed()?.content ?? "");

  function authorName(kind: "user" | "bot", id: string): string {
    if (kind === "user") {
      if (id === props.account.id) return props.account.display_name;
      return props.users.find((known) => known.id === id)?.display_name ?? id;
    }
    const known = props.bots.find((bot) => bot.id === id);
    if (known) return known.name;
    const deleted = props.board.deleted_bots?.find((bot) => bot.bot === id);
    return deleted ? t("group.botDeleted", { name: deleted.name }) : id;
  }

  function adopt(incoming: CanvasView | null): CanvasView | null {
    const latest = untrack(confirmed);
    if (latest === null) return incoming;
    if (incoming === null) return latest;
    return incoming.revision >= latest.revision ? incoming : latest;
  }

  // Switching to another Board or Account resets the editor, adopts that
  // Board's Canvas, and restores its own unsaved draft when one is waiting.
  // A live Canvas for the same Board is adopted without interrupting an open
  // draft; a lost race is still caught by `expected_revision` on Save.
  createEffect(
    () => ({
      key: draftKey(props.account.id, props.board.board),
      canvas: props.board.canvas ?? null,
    }),
    ({ key, canvas }) => {
      if (key === shownKey) {
        if (canvas !== null) setConfirmed(adopt(canvas));
        return;
      }
      shownKey = key;
      loadGeneration += 1;
      saveGeneration += 1;
      setSaving(false);
      setReloading(false);
      setSaveError(null);
      setConflict(null);
      setLoadError(null);
      setConfirmed(canvas);
      const stored = drafts.get(key);
      if (stored && untrack(writable)) {
        setBaseRevision(stored.baseRevision);
        setDraft(stored.draft);
        setEditing(true);
      } else {
        if (stored) drafts.delete(key);
        setBaseRevision(0);
        setDraft("");
        setEditing(false);
      }
    },
  );

  // The draft map mirrors the editor: an unsaved change is kept for its
  // Board, while a saved, discarded, clean, or read-only Canvas keeps none.
  createEffect(
    () => ({
      key: draftKey(props.account.id, props.board.board),
      editing: editing(),
      draft: draft(),
      baseRevision: baseRevision(),
      dirty: dirty(),
      writable: writable(),
    }),
    (state) => {
      if (state.key !== shownKey) return;
      if (state.editing && state.dirty && state.writable) {
        drafts.set(state.key, { draft: state.draft, baseRevision: state.baseRevision });
      } else {
        drafts.delete(state.key);
      }
    },
  );

  // Losing write access (an archived Board or a changed Grant) drops the
  // editor and its saved draft instead of leaving text that cannot be saved.
  createEffect(
    () => ({
      writable: writable(),
      key: draftKey(props.account.id, props.board.board),
    }),
    (state) => {
      if (state.writable) return;
      drafts.delete(state.key);
      setEditing(false);
      setDraft("");
      setSaveError(null);
      setConflict(null);
    },
  );

  function startEdit() {
    if (!writable()) return;
    const current = confirmed();
    setDraft(current?.content ?? "");
    setBaseRevision(current?.revision ?? 0);
    setSaveError(null);
    setConflict(null);
    setEditing(true);
  }

  function cancelEdit() {
    if (shownKey !== null) drafts.delete(shownKey);
    setEditing(false);
    setDraft("");
    setSaveError(null);
    setConflict(null);
  }

  async function save() {
    if (saving() || !writable() || !dirty()) return;
    const targetBoard = props.board.board;
    const targetAccount = props.account.id;
    const key = draftKey(targetAccount, targetBoard);
    const writeId = ++saveGeneration;
    setSaving(true);
    setSaveError(null);
    setConflict(null);
    try {
      const saved = await props.commands.command("board_canvas_save", {
        board: targetBoard,
        expected_revision: baseRevision(),
        content: draft(),
      });
      if (
        disposed ||
        props.board.board !== targetBoard ||
        props.account.id !== targetAccount ||
        writeId !== saveGeneration
      )
        return;
      const latest = untrack(confirmed);
      if (latest !== null && saved.revision < latest.revision) {
        setConflict(latest.revision);
        return;
      }
      setConfirmed(saved);
      setEditing(false);
      setDraft("");
      drafts.delete(key);
      props.onCanvasSaved?.(saved);
    } catch (reason) {
      if (
        disposed ||
        props.board.board !== targetBoard ||
        props.account.id !== targetAccount ||
        writeId !== saveGeneration
      )
        return;
      if (isCanvasConflict(reason)) {
        setConflict(canvasRevision(reason) ?? untrack(confirmed)?.revision ?? 0);
      } else {
        setSaveError(boardCommandError(reason));
      }
    } finally {
      if (!disposed && writeId === saveGeneration) setSaving(false);
    }
  }

  async function reload() {
    const targetBoard = props.board.board;
    const targetAccount = props.account.id;
    const key = draftKey(targetAccount, targetBoard);
    const current = ++loadGeneration;
    setReloading(true);
    setLoadError(null);
    try {
      const shown = await props.commands.command("board_show", { board: targetBoard });
      if (
        disposed ||
        props.board.board !== targetBoard ||
        props.account.id !== targetAccount ||
        current !== loadGeneration
      )
        return;
      const next = adopt(shown.canvas ?? null);
      setConfirmed(next);
      setEditing(false);
      setDraft("");
      drafts.delete(key);
      setConflict(null);
      setSaveError(null);
      if (next) props.onCanvasSaved?.(next);
    } catch (reason) {
      if (
        disposed ||
        props.board.board !== targetBoard ||
        props.account.id !== targetAccount ||
        current !== loadGeneration
      )
        return;
      setLoadError(boardCommandError(reason));
    } finally {
      if (!disposed && current === loadGeneration) setReloading(false);
    }
  }

  return (
    <section class="board-canvas" aria-label={t("canvas.title")}>
      <header class="board-canvas__head">
        <div class="board-canvas__titles">
          <h2 class="board-canvas__title">{t("canvas.title")}</h2>
          <Show when={confirmed()}>
            {(current) => (
              <p class="board-canvas__meta">
                <span>{t("canvas.version", { revision: current().revision })}</span>
                <span>
                  {t("canvas.updated", {
                    name: authorName(current().updated_by.kind, current().updated_by.id),
                    time: dateTimeLabel(current().updated_at),
                  })}
                </span>
              </p>
            )}
          </Show>
        </div>
        <Show when={writable() && !editing() && !reloading() && !loadError()}>
          <IconButton icon="edit" label={t("canvas.edit")} onClick={startEdit} />
        </Show>
      </header>

      <Show when={!writable()}>
        <Banner tone="info" class="board-canvas__hint">
          {props.board.archived ? t("boards.canvasLocked") : t("boards.canvasReadOnly")}
        </Banner>
      </Show>

      <Show when={loadError()}>
        {(said) => (
          <Banner
            tone="error"
            class="board-canvas__state"
            action={
              <Button variant="quiet" onClick={() => void reload()}>
                {t("canvas.retry")}
              </Button>
            }
          >
            {said()}
          </Banner>
        )}
      </Show>

      <Show when={!loadError() && reloading()}>
        <LoadingState class="board-canvas__state" label={t("common.loading")} />
      </Show>

      <Show when={!loadError() && !reloading()}>
        <Show
          when={editing()}
          fallback={
            <Show
              when={content() !== ""}
              fallback={
                <EmptyState
                  class="board-canvas__blank"
                  align="start"
                  title={t("boards.canvasEmpty")}
                  description={writable() ? t("boards.canvasEmpty.edit") : undefined}
                />
              }
            >
              <div class="board-canvas__read">
                <Markdown
                  text={confirmed()?.content ?? ""}
                  onExpandDiagram={diagramLightbox.open}
                />
              </div>
            </Show>
          }
        >
          <div class="board-canvas__editor">
            <Textarea
              class="board-canvas__textarea"
              ariaLabel={t("canvas.editor")}
              value={draft()}
              disabled={saving()}
              onInput={(event) => setDraft(event.currentTarget.value)}
            />
            <Show when={conflict() !== null}>
              <Banner
                tone="error"
                class="board-canvas__conflict"
                action={
                  <Button variant="quiet" onClick={() => void reload()}>
                    {t("canvas.reload")}
                  </Button>
                }
              >
                {t("boards.canvasConflict")}{" "}
                {t("canvas.conflict.revision", { revision: conflict() ?? 0 })}
              </Banner>
            </Show>
            <Show when={saveError()}>
              {(said) => (
                <Banner tone="error" class="board-canvas__conflict">
                  {t("canvas.saveFailed")} {said()}
                </Banner>
              )}
            </Show>
            <div class="board-canvas__actions">
              <Show when={dirty() || saving()}>
                <span class="board-canvas__status" role="status">
                  {saving() ? t("canvas.saving") : t("canvas.unsaved")}
                </span>
              </Show>
              <Button variant="quiet" disabled={saving()} onClick={cancelEdit}>
                {dirty() ? t("canvas.discard") : t("canvas.cancel")}
              </Button>
              <Button
                variant="primary"
                disabled={saving() || !writable() || !dirty()}
                onClick={() => void save()}
              >
                {saving() ? t("canvas.saving") : t("canvas.save")}
              </Button>
            </div>
          </div>
        </Show>
      </Show>
      {diagramLightbox.host()}
    </section>
  );
}
