import { createEffect, createSignal, For, onCleanup, Show } from "solid-js";
import type {
  Account,
  BoardCanvasDoc,
  BoardCanvasSummary,
  BoardView,
  Bot,
  Commands,
  User,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { canPostBoard } from "@/shared/lib/domain";
import { dateTimeLabel } from "@/shared/lib/format";
import Markdown from "@/shared/ui/Markdown";
import { boardCommandError, canvasRevision, isCanvasConflict } from "../model/errors";
import "./BoardCanvas.css";

// The Board's named Canvas documents. Every write names the revision the reader
// saw, so a save that lost the race keeps the reader's draft and says how far
// behind it is instead of overwriting newer text.
interface BoardCanvasProps {
  board: BoardView;
  account: Account;
  users: User[];
  bots: Bot[];
  commands: Commands;
  events: number;
  // The document and request a Board Search result named. The request makes
  // one focus applied once per search, even when the document title repeats.
  focusDoc?: string | null;
  focusRequest?: number | null;
  onFocusConsumed?: () => void;
  // The selected document lives with the Board, so switching tabs keeps it.
  selectedDoc?: string | null;
  // Advances on every selection change and Search focus; async writes capture
  // it and drop their answer when it no longer matches.
  selectionEpoch?: number;
  onSelectDoc?: (doc: string | null) => void;
  // Whether the current Search target matched no document and the Canvas must
  // stay at its root. Owned by the Board so a remount keeps the root state.
  focusMissed?: boolean;
  onFocusMissed?: (missed: boolean) => void;
}

const MAX_DOCUMENTS = 16;
const FIRST_DOCUMENT = "Overview";

export default function BoardCanvas(props: BoardCanvasProps) {
  const [summaries, setSummaries] = createSignal<BoardCanvasSummary[]>([]);
  const selected = () => props.selectedDoc ?? null;
  const selectDoc = (doc: string | null) => props.onSelectDoc?.(doc);
  const [doc, setDoc] = createSignal<BoardCanvasDoc | null>(null);
  const [docsLoading, setDocsLoading] = createSignal(true);
  const [docsError, setDocsError] = createSignal<string | null>(null);
  const [docLoading, setDocLoading] = createSignal(false);
  const [docError, setDocError] = createSignal<string | null>(null);
  const [editing, setEditing] = createSignal(false);
  const [draft, setDraft] = createSignal("");
  const [baseRevision, setBaseRevision] = createSignal(0);
  const [saving, setSaving] = createSignal(false);
  const [saveError, setSaveError] = createSignal<string | null>(null);
  const [conflict, setConflict] = createSignal<number | null>(null);
  const [creating, setCreating] = createSignal(false);
  const [newName, setNewName] = createSignal("");
  const [createError, setCreateError] = createSignal<string | null>(null);
  const [pendingDoc, setPendingDoc] = createSignal<string | null>(null);
  const focusMissed = () => props.focusMissed === true;
  const markFocusMissed = (missed: boolean) => props.onFocusMissed?.(missed);
  let appliedRequest: number | null = null;
  let pendingFocusEpoch: number | null = null;
  let docsGeneration = 0;
  let docGeneration = 0;
  // Only the latest Save/Create owns the shared busy flag. Selection validity
  // is the epoch's job, never this counter's.
  let writeGeneration = 0;
  const selectionEpoch = () => props.selectionEpoch ?? 0;
  // A Board switch or a tab unmount can leave a read or create in flight. Its
  // answer belongs to the Canvas that asked, never to the one on screen now.
  let disposed = false;
  onCleanup(() => {
    disposed = true;
    docsGeneration += 1;
    docGeneration += 1;
    writeGeneration += 1;
  });

  const writable = () => canPostBoard(props.board, props.account) && !props.board.archived;
  const atLimit = () => summaries().length >= MAX_DOCUMENTS;
  const authorName = (kind: "user" | "bot", id: string): string => {
    if (kind === "user") {
      if (id === props.account.id) return props.account.display_name;
      return props.users.find((known) => known.id === id)?.display_name ?? id;
    }
    const known = props.bots.find((bot) => bot.id === id);
    if (known) return known.name;
    const deleted = props.board.deleted_bots?.find((bot) => bot.bot === id);
    return deleted ? t("group.botDeleted", { name: deleted.name }) : id;
  };

  async function readDocs(): Promise<void> {
    const current = ++docsGeneration;
    const epochAtStart = selectionEpoch();
    try {
      const answer = await props.commands.command("board_canvas_read", {
        board: props.board.board,
      });
      if (disposed || current !== docsGeneration) return;
      const rows = Array.isArray(answer) ? answer : [];
      setSummaries(rows);
      setDocsError(null);
      // A focused document takes precedence once. The Space's Board and Canvas
      // results share one kind, so the result title is matched against a
      // document's exact displayed name (`Board / Document`) rather than
      // split. A Board name matches nothing and leaves the Canvas root empty.
      const wanted = pendingDoc();
      if (wanted !== null) {
        // The focus is fresh only while its epoch is current. A selection or a
        // newer Search that landed during the read retires this one.
        if (pendingFocusEpoch === selectionEpoch()) {
          const matched = rows.find(
            (row) => row.doc === wanted || `${props.board.name} / ${row.doc}` === wanted,
          );
          setPendingDoc(null);
          pendingFocusEpoch = null;
          markFocusMissed(matched === undefined);
          selectDoc(matched?.doc ?? null);
          props.onFocusConsumed?.();
        } else {
          setPendingDoc(null);
          pendingFocusEpoch = null;
        }
      } else if (focusMissed()) {
        // A Search result that matched no document stays at the Canvas root
        // until the reader chooses one; a later event must not pick the first.
        selectDoc(null);
      } else if (epochAtStart === selectionEpoch()) {
        // The selected document may have gone away; keep it while it exists.
        const chosen = selected();
        selectDoc(
          chosen !== null && rows.some((row) => row.doc === chosen)
            ? chosen
            : (rows[0]?.doc ?? null),
        );
      }
    } catch (reason) {
      if (disposed || current !== docsGeneration) return;
      setDocsError(boardCommandError(reason));
    } finally {
      if (!disposed && current === docsGeneration) setDocsLoading(false);
    }
  }

  async function readDoc(name: string, quiet: boolean): Promise<void> {
    const current = ++docGeneration;
    const epochAtStart = selectionEpoch();
    if (!quiet) setDocLoading(true);
    try {
      const answer = await props.commands.command("board_canvas_read", {
        board: props.board.board,
        doc: name,
      });
      if (disposed || current !== docGeneration || epochAtStart !== selectionEpoch()) return;
      if (!Array.isArray(answer) && answer.doc === name) {
        setDoc(answer);
        setDocError(null);
      }
    } catch (reason) {
      if (disposed || current !== docGeneration || epochAtStart !== selectionEpoch()) return;
      setDocError(boardCommandError(reason));
    } finally {
      if (!disposed && current === docGeneration) setDocLoading(false);
    }
  }

  // The documents follow the Board and every Canvas event. A quiet re-read
  // keeps the editor's draft on screen.
  createEffect(
    () => [props.board.board, props.events] as const,
    ([board], previous) => {
      const changedBoard = previous === undefined || previous[0] !== board;
      docsGeneration += 1;
      if (changedBoard) {
        setDoc(null);
        setEditing(false);
        setDraft("");
        setConflict(null);
        setSaveError(null);
        setCreating(false);
        appliedRequest = null;
        setPendingDoc(null);
        setDocsLoading(true);
      }
      void readDocs();
    },
  );

  // A focus request is consumed once by its request number. Later reads and
  // events keep the document the reader chose; a new Search with the same
  // document title carries a new request and locates it again.
  createEffect(
    () => [props.focusRequest ?? null, props.focusDoc ?? null] as const,
    ([request, name]) => {
      if (request === null || name === null || request === appliedRequest) return;
      appliedRequest = request;
      setPendingDoc(name);
      pendingFocusEpoch = selectionEpoch();
      if (!docsLoading()) {
        const matched = summaries().find(
          (row) => row.doc === name || `${props.board.name} / ${row.doc}` === name,
        );
        setPendingDoc(null);
        pendingFocusEpoch = null;
        markFocusMissed(matched === undefined);
        selectDoc(matched?.doc ?? null);
        props.onFocusConsumed?.();
      }
    },
  );

  // The selected document is read whenever it changes, and quietly again when
  // the record moves.
  createEffect(
    () => [props.board.board, selected(), props.events] as const,
    ([, name], previous) => {
      const changed = previous === undefined || previous[1] !== name;
      if (name === null) {
        // A cleared selection retires the document read that was on its way;
        // the parent already advanced the epoch. An event with no selection
        // change only clears a stale document, it does not invalidate writes.
        docGeneration += 1;
        setDoc(null);
        setDocLoading(false);
        setDocError(null);
        if (changed) {
          setEditing(false);
          setDraft("");
          setConflict(null);
          setSaveError(null);
          setCreating(false);
        }
        return;
      }
      if (changed) {
        setEditing(false);
        setDraft("");
        setConflict(null);
        setSaveError(null);
        setDoc(null);
      }
      void readDoc(name, !changed);
    },
  );

  function startEdit() {
    const current = doc();
    if (current === null || !writable()) return;
    setDraft(current.content);
    setBaseRevision(current.revision);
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
    const current = doc();
    if (current === null || saving() || !writable()) return;
    const targetBoard = props.board.board;
    const targetDoc = current.doc;
    const writeId = ++writeGeneration;
    const epochAtStart = selectionEpoch();
    setSaving(true);
    setSaveError(null);
    setConflict(null);
    try {
      const saved = await props.commands.command("board_canvas_save", {
        board: targetBoard,
        doc: targetDoc,
        expected_revision: baseRevision(),
        content: draft(),
      });
      if (disposed || props.board.board !== targetBoard) return;
      if (epochAtStart !== selectionEpoch() || selected() !== targetDoc) {
        // The reader moved to the Canvas root or another document while the
        // write was on its way; the answer must not reopen the old document.
        void readDocs();
        return;
      }
      setDoc(saved);
      setEditing(false);
      setDraft("");
      await readDocs();
    } catch (reason) {
      if (disposed || props.board.board !== targetBoard || epochAtStart !== selectionEpoch())
        return;
      if (isCanvasConflict(reason)) {
        setConflict(canvasRevision(reason));
      } else {
        setSaveError(boardCommandError(reason));
      }
    } finally {
      if (writeId === writeGeneration) setSaving(false);
    }
  }

  async function reload() {
    const name = selected();
    if (name === null) return;
    setEditing(false);
    setDraft("");
    setConflict(null);
    setSaveError(null);
    docGeneration += 1;
    await readDoc(name, false);
    await readDocs();
  }

  function startCreate() {
    setNewName(summaries().length === 0 ? FIRST_DOCUMENT : "");
    setCreateError(null);
    setCreating(true);
  }

  async function create() {
    const name = newName().trim();
    if (name === "" || saving() || !writable()) return;
    const boardAtStart = props.board.board;
    const writeId = ++writeGeneration;
    const epochAtStart = selectionEpoch();
    setSaving(true);
    setCreateError(null);
    try {
      const saved = await props.commands.command("board_canvas_save", {
        board: boardAtStart,
        doc: name,
        expected_revision: 0,
        content: "",
      });
      if (
        disposed ||
        props.board.board !== boardAtStart ||
        epochAtStart !== selectionEpoch() ||
        writeId !== writeGeneration
      ) {
        if (!disposed && props.board.board === boardAtStart) void readDocs();
        return;
      }
      setCreating(false);
      setNewName("");
      markFocusMissed(false);
      selectDoc(saved.doc);
      setDoc(saved);
      await readDocs();
    } catch (reason) {
      if (
        disposed ||
        props.board.board !== boardAtStart ||
        epochAtStart !== selectionEpoch() ||
        writeId !== writeGeneration
      ) {
        return;
      }
      // A duplicate name is refused as a lost revision race (the current
      // document is ahead of the zero this create names), so say what the
      // reader has to change instead of repeating the conflict wording.
      setCreateError(
        isCanvasConflict(reason) ? t("boards.canvasExists", { name }) : boardCommandError(reason),
      );
    } finally {
      if (writeId === writeGeneration) setSaving(false);
    }
  }

  return (
    <section class="board-canvas" aria-label={t("canvas.title")}>
      <aside class="board-canvas__rail" aria-label={t("boards.canvasDocuments")}>
        <h2 class="board-canvas__rail-title">{t("boards.canvasDocuments")}</h2>
        <Show when={docsError()}>
          {(said) => (
            <div class="board-canvas__state">
              <p role="alert">{said()}</p>
              <button class="btn btn--quiet" type="button" onClick={() => void readDocs()}>
                {t("canvas.retry")}
              </button>
            </div>
          )}
        </Show>
        <Show when={!docsError() && docsLoading()}>
          <p class="board-canvas__state" role="status">
            {t("common.loading")}
          </p>
        </Show>
        <Show when={!docsError() && !docsLoading()}>
          <Show
            when={summaries().length > 0}
            fallback={<p class="board-canvas__state">{t("boards.canvasEmpty")}</p>}
          >
            <ul class="board-canvas__documents">
              <For each={summaries()}>
                {(summary) => (
                  <li>
                    <button
                      class={`board-canvas__document${selected() === summary.doc ? " is-active" : ""}`}
                      type="button"
                      aria-pressed={selected() === summary.doc ? "true" : "false"}
                      aria-label={t("boards.canvasOpen", { name: summary.doc })}
                      onClick={() => {
                        markFocusMissed(false);
                        selectDoc(summary.doc);
                      }}
                    >
                      <span class="board-canvas__document-name">{summary.doc}</span>
                      <span class="board-canvas__document-meta">
                        {t("canvas.version", { revision: summary.revision })}
                      </span>
                    </button>
                  </li>
                )}
              </For>
            </ul>
          </Show>
          <Show when={writable()}>
            <Show when={!atLimit()} fallback={<p class="field__hint">{t("boards.canvasLimit")}</p>}>
              <Show
                when={creating()}
                fallback={
                  <button
                    class="btn btn--quiet board-canvas__new"
                    type="button"
                    onClick={startCreate}
                  >
                    {t("boards.canvasNew")}
                  </button>
                }
              >
                <div class="board-canvas__create">
                  <label class="field">
                    <span class="field__label">{t("boards.canvasNewName")}</span>
                    <input
                      class="input"
                      name="canvas_doc_name"
                      type="text"
                      value={newName()}
                      disabled={saving()}
                      onInput={(event) => {
                        setNewName(event.currentTarget.value);
                        setCreateError(null);
                      }}
                    />
                  </label>
                  <Show when={createError()}>
                    {(said) => (
                      <p class="field__error" role="alert">
                        {said()}
                      </p>
                    )}
                  </Show>
                  <div class="board-canvas__create-actions">
                    <button
                      class="btn btn--quiet"
                      type="button"
                      disabled={saving()}
                      onClick={() => setCreating(false)}
                    >
                      {t("common.cancel")}
                    </button>
                    <button
                      class="btn btn--primary"
                      type="button"
                      disabled={saving() || newName().trim() === ""}
                      onClick={() => void create()}
                    >
                      {saving() ? t("boards.canvasCreating") : t("boards.canvasCreate")}
                    </button>
                  </div>
                </div>
              </Show>
            </Show>
          </Show>
          <Show when={!writable()}>
            <p class="field__hint">
              {props.board.archived ? t("boards.canvasLocked") : t("boards.canvasReadOnly")}
            </p>
          </Show>
        </Show>
      </aside>

      <div class="board-canvas__pane">
        <Show when={docError()}>
          {(said) => (
            <div class="board-canvas__state">
              <p role="alert">{said()}</p>
              <button class="btn btn--quiet" type="button" onClick={() => void reload()}>
                {t("canvas.retry")}
              </button>
            </div>
          )}
        </Show>
        <Show when={!docError() && docLoading()}>
          <p class="board-canvas__state" role="status">
            {t("common.loading")}
          </p>
        </Show>
        <Show when={!docError() && !docLoading() && selected() === null && summaries().length > 0}>
          <p class="board-canvas__blank">{t("boards.canvasChoose")}</p>
        </Show>
        <Show when={!docError() && !docLoading() && doc()}>
          {(current) => (
            <>
              <header class="board-canvas__head">
                <div class="board-canvas__titles">
                  <h2 class="board-canvas__title">{current().doc}</h2>
                  <p class="board-canvas__meta">
                    <span>{t("canvas.version", { revision: current().revision })}</span>
                    <span>
                      {t("canvas.updated", {
                        name: authorName(current().updated_by.kind, current().updated_by.id),
                        time: dateTimeLabel(current().updated_at),
                      })}
                    </span>
                  </p>
                </div>
                <Show when={writable() && !editing()}>
                  <button class="btn btn--quiet" type="button" onClick={startEdit}>
                    {t("canvas.edit")}
                  </button>
                </Show>
              </header>

              <Show
                when={editing()}
                fallback={
                  <Show
                    when={current().content.trim() !== ""}
                    fallback={<p class="board-canvas__empty">{t("boards.canvasEmptyDoc")}</p>}
                  >
                    <div class="board-canvas__read">
                      <Markdown text={current().content} />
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
                    <button
                      class="btn btn--primary"
                      type="button"
                      disabled={saving()}
                      onClick={() => void save()}
                    >
                      {saving() ? t("canvas.saving") : t("canvas.save")}
                    </button>
                    <button
                      class="btn btn--quiet"
                      type="button"
                      disabled={saving()}
                      onClick={cancelEdit}
                    >
                      {t("canvas.cancel")}
                    </button>
                  </div>
                </div>
              </Show>
            </>
          )}
        </Show>
        <Show when={!docsError() && !docsLoading() && summaries().length === 0}>
          <div class="board-canvas__blank">
            <h2>{t("boards.canvasEmpty")}</h2>
            <p>{writable() ? t("boards.canvasEmpty.edit") : t("boards.canvasEmpty.read")}</p>
          </div>
        </Show>
      </div>
    </section>
  );
}
