import { createEffect, createSignal, onCleanup, Show, untrack } from "solid-js";
import type { Account, BoardView, Bot, CanvasView, Commands, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import { canPostBoard } from "@/shared/lib/domain";
import { dateTimeLabel } from "@/shared/lib/format";
import Markdown from "@/shared/ui/Markdown";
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

export default function BoardCanvas(props: BoardCanvasProps) {
  const [confirmed, setConfirmed] = createSignal<CanvasView | null>(props.board.canvas ?? null);
  const [editing, setEditing] = createSignal(false);
  const [draft, setDraft] = createSignal("");
  const [baseRevision, setBaseRevision] = createSignal(0);
  const [saving, setSaving] = createSignal(false);
  const [saveError, setSaveError] = createSignal<string | null>(null);
  const [conflict, setConflict] = createSignal<number | null>(null);
  const [reloading, setReloading] = createSignal(false);
  const [loadError, setLoadError] = createSignal<string | null>(null);

  let shownBoard: string | null = null;
  let loadGeneration = 0;
  let saveGeneration = 0;
  let disposed = false;

  onCleanup(() => {
    disposed = true;
    loadGeneration += 1;
    saveGeneration += 1;
  });

  const writable = () => canPostBoard(props.board, props.account) && !props.board.archived;
  const content = () => confirmed()?.content.trim() ?? "";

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

  // Switching to another Board resets the editor and adopts that Board's Canvas.
  createEffect(
    () => props.board.board,
    (id) => {
      if (id === shownBoard) return;
      shownBoard = id;
      loadGeneration += 1;
      saveGeneration += 1;
      setSaving(false);
      setReloading(false);
      setEditing(false);
      setDraft("");
      setBaseRevision(0);
      setSaveError(null);
      setConflict(null);
      setLoadError(null);
      setConfirmed(untrack(() => props.board.canvas ?? null));
    },
  );

  // Live updates re-read `board_show` in the parent and pass a newer Canvas
  // down. Adopt it without interrupting an open draft; a lost race is still
  // caught by `expected_revision` on Save.
  createEffect(
    () => props.board.canvas ?? null,
    (incoming) => {
      if (incoming === null) return;
      setConfirmed(adopt(incoming));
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
    setEditing(false);
    setDraft("");
    setSaveError(null);
    setConflict(null);
  }

  async function save() {
    if (saving() || !writable()) return;
    const targetBoard = props.board.board;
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
      if (disposed || props.board.board !== targetBoard || writeId !== saveGeneration) return;
      const latest = untrack(confirmed);
      if (latest !== null && saved.revision < latest.revision) {
        setConflict(latest.revision);
        return;
      }
      setConfirmed(saved);
      setEditing(false);
      setDraft("");
      props.onCanvasSaved?.(saved);
    } catch (reason) {
      if (disposed || props.board.board !== targetBoard || writeId !== saveGeneration) return;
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
    const current = ++loadGeneration;
    setReloading(true);
    setLoadError(null);
    try {
      const shown = await props.commands.command("board_show", { board: targetBoard });
      if (disposed || props.board.board !== targetBoard || current !== loadGeneration) return;
      const next = adopt(shown.canvas ?? null);
      setConfirmed(next);
      setEditing(false);
      setDraft("");
      setConflict(null);
      setSaveError(null);
      if (next) props.onCanvasSaved?.(next);
    } catch (reason) {
      if (disposed || props.board.board !== targetBoard || current !== loadGeneration) return;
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
          <button class="btn btn--quiet" type="button" onClick={startEdit}>
            {t("canvas.edit")}
          </button>
        </Show>
      </header>

      <Show when={!writable()}>
        <p class="field__hint board-canvas__hint">
          {props.board.archived ? t("boards.canvasLocked") : t("boards.canvasReadOnly")}
        </p>
      </Show>

      <Show when={loadError()}>
        {(said) => (
          <div class="board-canvas__state">
            <p role="alert">{said()}</p>
            <button class="btn btn--quiet" type="button" onClick={() => void reload()}>
              {t("canvas.retry")}
            </button>
          </div>
        )}
      </Show>

      <Show when={!loadError() && reloading()}>
        <p class="board-canvas__state" role="status">
          {t("common.loading")}
        </p>
      </Show>

      <Show when={!loadError() && !reloading()}>
        <Show
          when={editing()}
          fallback={
            <Show
              when={content() !== ""}
              fallback={
                <div class="board-canvas__blank">
                  <h3>{t("boards.canvasEmpty")}</h3>
                  <Show when={writable()}>
                    <p>{t("boards.canvasEmpty.edit")}</p>
                  </Show>
                </div>
              }
            >
              <div class="board-canvas__read">
                <Markdown text={confirmed()?.content ?? ""} />
              </div>
            </Show>
          }
        >
          <div class="board-canvas__editor">
            <textarea
              class="input board-canvas__textarea"
              aria-label={t("canvas.editor")}
              value={draft()}
              disabled={saving()}
              onInput={(event) => setDraft(event.currentTarget.value)}
            />
            <Show when={conflict() !== null}>
              <div class="board-canvas__conflict" role="alert">
                <p>{t("boards.canvasConflict")}</p>
                <p class="field__hint">
                  {t("canvas.conflict.revision", { revision: conflict() ?? 0 })}
                </p>
                <button class="btn btn--quiet" type="button" onClick={() => void reload()}>
                  {t("canvas.reload")}
                </button>
              </div>
            </Show>
            <Show when={saveError()}>
              {(said) => (
                <div class="board-canvas__conflict" role="alert">
                  <p>{t("canvas.saveFailed")}</p>
                  <p class="field__hint">{said()}</p>
                </div>
              )}
            </Show>
            <div class="board-canvas__actions">
              <button class="btn btn--quiet" type="button" disabled={saving()} onClick={cancelEdit}>
                {t("canvas.cancel")}
              </button>
              <button
                class="btn btn--primary"
                type="button"
                disabled={saving() || !writable()}
                onClick={() => void save()}
              >
                {saving() ? t("canvas.saving") : t("canvas.save")}
              </button>
            </div>
          </div>
        </Show>
      </Show>
    </section>
  );
}
