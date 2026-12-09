import { createEffect, createSignal, onCleanup, Show, untrack } from "solid-js";
import type { Account, Author, Bot, Commands, Group, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import { canPostGroup } from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import { dateTimeLabel } from "@/shared/lib/format";
import Icon from "@/shared/ui/Icon";
import Markdown from "@/shared/ui/Markdown";
import "./GroupCanvas.css";

// The Canvas as it arrives from a read or a save. The generated Group type
// already names it; deriving it here keeps the component off the generated
// module, which only the shared api segment imports.
type Canvas = NonNullable<Group["canvas"]>;

interface GroupCanvasProps {
  group: Group;
  account: Account;
  users: User[];
  bots: Bot[];
  commands: Commands;
  // Wide windows place the Canvas beside the selected Group view; below its
  // breakpoint the Canvas is the one surface and owns Back.
  wide: boolean;
  onClose: () => void;
}

function isConflict(reason: unknown): boolean {
  return (
    reason !== null &&
    typeof reason === "object" &&
    "code" in reason &&
    (reason as { code?: unknown }).code === "conflict"
  );
}

// A refused save names the current revision in its message. The client shows it
// beside its own words, so the reader knows how far behind they are.
function conflictedRevision(reason: unknown): number | null {
  if (reason === null || typeof reason !== "object") return null;
  const message = (reason as { message?: unknown }).message;
  if (typeof message !== "string") return null;
  const match = /revision (\d+)/.exec(message);
  return match ? Number(match[1]) : null;
}

// The Group's shared Markdown Canvas. The Space owns the record and its
// revision check; this view reads the body with `group_show` and sends a
// whole-text write with the revision the reader saw.
//
// A Group in a list carries only the Canvas's presence (`canvas_present`):
// the body, revision, writer, and time come from `group_show` and from live
// save events. The list value is a presence hint, never the read view; an
// already-read body is never blanked by a list update with no body.
export default function GroupCanvas(props: GroupCanvasProps) {
  const [confirmed, setConfirmed] = createSignal<Canvas | null>(null);
  const [editing, setEditing] = createSignal(false);
  const [draft, setDraft] = createSignal("");
  // The revision the reader opened the editor on. A save names it even when a
  // live event moves the Canvas meanwhile, so the Space refuses a lost race.
  const [baseRevision, setBaseRevision] = createSignal(0);
  const [saving, setSaving] = createSignal(false);
  const [saveError, setSaveError] = createSignal<string | null>(null);
  const [conflict, setConflict] = createSignal<{ revision: number | null } | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [loadError, setLoadError] = createSignal<string | null>(null);
  let generation = 0;
  // Saves name the Group they started for. A switch invalidates the in-flight
  // answer so the Group the reader moved to never shows the old Group's state.
  let saveGeneration = 0;
  onCleanup(() => {
    saveGeneration += 1;
  });

  const canEdit = () => canPostGroup(props.group, props.account);
  // The head names a revision only once the body or a live save reaches the
  // view; a list entry carries no Canvas object at all.
  const headCanvas = () => confirmed() ?? props.group.canvas ?? null;
  const content = () => confirmed()?.content.trim() ?? "";

  // A read response only replaces a newer confirmed Canvas when it is at least
  // as new. The body of an older answer says nothing about the newer revision.
  function adopt(incoming: Canvas | null): Canvas | null {
    const latest = confirmed();
    if (latest === null) return incoming;
    if (incoming === null) return latest;
    return incoming.revision >= latest.revision ? incoming : latest;
  }

  // Reads the Group's full Canvas. A manual reload replaces the view; a quiet
  // reconcile keeps the reader's draft on screen.
  async function read(group: string, options: { loading: boolean; keepEditor: boolean }) {
    const current = ++generation;
    if (options.loading) {
      setLoading(true);
      setLoadError(null);
    }
    try {
      const shown = await props.commands.command<Group>("group_show", { group });
      if (current !== generation) return;
      setConfirmed(adopt(shown.canvas ?? null));
      if (options.loading) setLoadError(null);
      if (!options.keepEditor) {
        setEditing(false);
        setDraft("");
        setSaveError(null);
        setConflict(null);
      }
    } catch (reason) {
      if (current !== generation) return;
      if (options.loading) setLoadError(messageFor(reason));
    } finally {
      // The newest read owns the loading state: an older initial read may have
      // been superseded by a quiet reconcile while it was in flight.
      if (current === generation) setLoading(false);
    }
  }

  // A different Group starts its own read: the editor, draft, and conflict
  // belong to the Group the reader left. Both the first mount and a switch
  // read the body, because a list entry never carries it.
  let shownGroup: string | null = null;
  createEffect(
    () => props.group.id,
    (id) => {
      if (id === shownGroup) return;
      shownGroup = id;
      saveGeneration += 1;
      setSaving(false);
      setConfirmed(null);
      setEditing(false);
      setDraft("");
      setSaveError(null);
      setConflict(null);
      setLoadError(null);
      setLoading(true);
      void read(id, { loading: true, keepEditor: true });
    },
  );

  // A live save reaches the Group object the Chat holds with its whole body, so
  // it advances the confirmed Canvas even while the reader edits or saves —
  // including a clear, which is a real revision with empty content. A list
  // update carries no body: it is read again only when its presence mark
  // disagrees with what the reader already has, and never blanks it.
  createEffect(
    () => ({ canvas: props.group.canvas, present: props.group.canvas_present }),
    ({ canvas: incoming, present }) => {
      const latest = untrack(confirmed);
      if (incoming !== undefined) {
        if (latest === null || incoming.revision >= latest.revision) setConfirmed(incoming);
        return;
      }
      // A list entry only says whether a non-empty Canvas exists (and lists
      // carry no revision at all), so the body is read again just when that
      // mark no longer matches the confirmed Canvas.
      if (latest === null || typeof present !== "boolean") return;
      const knownPresent = latest.content.trim() !== "";
      if (present !== knownPresent) {
        void read(
          untrack(() => props.group.id),
          { loading: false, keepEditor: true },
        );
      }
    },
  );

  function authorName(author: Author): string {
    if (author.kind === "user") {
      if (author.id === props.account.id) return props.account.display_name;
      return props.users.find((user) => user.id === author.id)?.display_name ?? author.id;
    }
    return props.bots.find((bot) => bot.id === author.id)?.name ?? author.id;
  }

  function updatedLabel(current: Canvas): string {
    return t("canvas.updated", {
      name: authorName(current.updated_by),
      time: dateTimeLabel(current.updated_at),
    });
  }

  function startEdit() {
    setDraft(confirmed()?.content ?? "");
    setBaseRevision(confirmed()?.revision ?? 0);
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

  // A reload replaces the view: it reads the Group again, drops the editor, and
  // shows the newer Canvas instead of overwriting it.
  async function reload() {
    await read(props.group.id, { loading: true, keepEditor: false });
  }

  async function save() {
    if (saving()) return;
    const targetGroup = props.group.id;
    const currentSave = ++saveGeneration;
    const settled = () => currentSave === saveGeneration && shownGroup === targetGroup;
    setSaving(true);
    setSaveError(null);
    setConflict(null);
    try {
      const saved = await props.commands.command<Canvas>("group_canvas_save", {
        group: targetGroup,
        expected_revision: baseRevision(),
        content: draft(),
      });
      if (!settled()) return;
      const latest = untrack(confirmed);
      if (latest !== null && saved.revision < latest.revision) {
        // A newer Canvas landed while this save was in flight. Keep the draft
        // and say so; the older answer must not pass for the current Canvas.
        setConflict({ revision: latest.revision });
        return;
      }
      setConfirmed(saved);
      setEditing(false);
      setDraft("");
    } catch (reason) {
      if (!settled()) return;
      if (isConflict(reason)) {
        setConflict({
          revision: conflictedRevision(reason) ?? untrack(confirmed)?.revision ?? null,
        });
      } else {
        setSaveError(messageFor(reason));
      }
    } finally {
      if (settled()) setSaving(false);
    }
  }

  function emptyState() {
    return (
      <div class="group-canvas__empty">
        <h3>{t("canvas.empty")}</h3>
        <p>{t("canvas.empty.text")}</p>
      </div>
    );
  }

  return (
    <section class="group-canvas" aria-label={t("canvas.title")}>
      <header class="group-canvas__head">
        <Show when={!props.wide}>
          <button
            class="group-canvas__back"
            type="button"
            aria-label={t("canvas.back")}
            onClick={props.onClose}
          >
            <Icon name="chevron-left" size="sm" />
          </button>
        </Show>
        <div class="group-canvas__titles">
          <h2 class="group-canvas__title">{t("canvas.title")}</h2>
          <Show when={headCanvas()}>
            {(current) => (
              <p class="group-canvas__meta">
                <span class="group-canvas__revision">
                  {t("canvas.version", { revision: current().revision })}
                </span>
                <span class="group-canvas__updated">{updatedLabel(current())}</span>
              </p>
            )}
          </Show>
        </div>
        <Show when={canEdit() && !editing() && !loading() && !loadError()}>
          <button class="btn btn--quiet" type="button" onClick={startEdit}>
            {t("canvas.edit")}
          </button>
        </Show>
      </header>
      <div class="group-canvas__body">
        <Show when={loadError()}>
          {(said) => (
            <div class="group-canvas__state">
              <p role="alert">{t("canvas.loadFailed")}</p>
              <p class="group-canvas__detail">{said()}</p>
              <button class="btn btn--quiet" type="button" onClick={() => void reload()}>
                {t("canvas.retry")}
              </button>
            </div>
          )}
        </Show>
        <Show when={!loadError() && loading()}>
          <p class="group-canvas__state" role="status">
            {t("common.loading")}
          </p>
        </Show>
        <Show when={!loadError() && !loading()}>
          <Show
            when={editing()}
            fallback={
              <Show when={content() !== ""} fallback={emptyState()}>
                <div class="group-canvas__read">
                  <Markdown text={confirmed()?.content ?? ""} />
                </div>
              </Show>
            }
          >
            <div class="group-canvas__editor">
              <textarea
                class="input group-canvas__textarea"
                aria-label={t("canvas.editor")}
                value={draft()}
                disabled={saving()}
                onInput={(event) => setDraft(event.currentTarget.value)}
              />
              <Show when={conflict()}>
                {(current) => (
                  <div class="group-canvas__conflict" role="alert">
                    <p>{t("canvas.conflict")}</p>
                    <Show when={current().revision !== null}>
                      <p class="group-canvas__detail">
                        {t("canvas.conflict.revision", {
                          revision: current().revision ?? 0,
                        })}
                      </p>
                    </Show>
                    <button class="btn btn--quiet" type="button" onClick={() => void reload()}>
                      {t("canvas.reload")}
                    </button>
                  </div>
                )}
              </Show>
              <Show when={saveError()}>
                {(said) => (
                  <div class="group-canvas__error" role="alert">
                    <p>{t("canvas.saveFailed")}</p>
                    <p class="group-canvas__detail">{said()}</p>
                  </div>
                )}
              </Show>
              <div class="group-canvas__actions">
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
        </Show>
      </div>
    </section>
  );
}
