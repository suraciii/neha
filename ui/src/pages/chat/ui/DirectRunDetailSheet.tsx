// The direct inspection sheet: one action or the Run's usage in the shared
// right drawer (desktop) / bottom sheet (phone) without opening the full Run
// reader behind it. The outer Run details overlay owns the single phone
// history step; this shell only loads and resolves the trace target.
import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  onCleanup,
  Show,
  untrack,
} from "solid-js";
import { FileLightbox, type FileLightboxImage } from "@/entities/file";
import type { Commands, Computer, RunItemDetailResult, RunTraceResult } from "@/shared/api";
import { t } from "@/shared/i18n";
import { type BackgroundProcessItem, computerNameOf } from "@/shared/lib/computers";
import { createNarrowViewport } from "@/shared/lib/interaction";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import { LoadingState } from "@/shared/ui/Spinner";
import { CodingConversationView } from "@/widgets/background-processes";
import type { DirectInspectTarget } from "../model/surface";
import RunDetailSheet, {
  type DetailTarget,
  type ProcessConversationTarget,
} from "./RunDetailSheet";
import {
  fetchInitialRunTrace,
  findTraceAction,
  locateTraceAction,
  recordActionOrder,
  stepOfTraceAction,
} from "./runTraceLoader";

export interface DirectRunDetailSheetProps {
  run: string;
  target: DirectInspectTarget;
  commands: Commands;
  computers?: Computer[];
  onClose: () => void;
  onViewFullRun?: (trigger: HTMLElement) => void;
  opener?: HTMLElement | null;
  stepBackRef?: (fn: (() => boolean) | undefined) => void;
}

export default function DirectRunDetailSheet(props: DirectRunDetailSheetProps) {
  const titleId = createUniqueId();
  const narrow = createNarrowViewport();
  const [trace, setTrace] = createSignal<RunTraceResult | null>(null);
  const [traceRun, setTraceRun] = createSignal<string | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [failed, setFailed] = createSignal(false);
  const [lightbox, setLightbox] = createSignal<{
    images: FileLightboxImage[];
    index: number;
  } | null>(null);
  const [conversation, setConversation] = createSignal<{
    target: ProcessConversationTarget;
    replaceHistory: boolean;
  } | null>(null);

  let generation = 0;
  let targetGeneration = 0;
  let loadedRun: string | null = null;
  let refreshAttemptedFor: string | null = null;
  let disposed = false;
  let actionOrder = new Map<string, number>();
  let detailCache = new Map<string, RunItemDetailResult>();
  let processCache = new Map<string, BackgroundProcessItem | null>();

  onCleanup(() => {
    disposed = true;
    generation += 1;
    targetGeneration += 1;
  });

  const currentTrace = (): RunTraceResult | null => (traceRun() === props.run ? trace() : null);

  // Derive the detail target from the loaded trace so switching between rows
  // of one Run is synchronous and never refetches an already loaded page.
  const sameTarget = (left: DetailTarget | null, right: DetailTarget | null): boolean => {
    if (left === right) return true;
    if (left === null || right === null || left.kind !== right.kind) return false;
    if (left.kind === "action" && right.kind === "action") {
      return (
        left.step === right.step &&
        left.action === right.action &&
        left.computerName === right.computerName
      );
    }
    return true;
  };
  const detailTarget = createMemo<DetailTarget | null>(
    () => {
      const current = currentTrace();
      if (current === null) return null;
      if (props.target.kind === "usage") return { kind: "usage" };
      const found = findTraceAction(current, props.target.action);
      if (found === undefined) return null;
      const step = stepOfTraceAction(current, props.target.action);
      if (step === null) return null;
      const computer = found.computer?.trim() ?? "";
      return {
        kind: "action",
        step,
        action: found,
        computerName: computer === "" ? null : computerNameOf(computer, props.computers, undefined),
      };
    },
    { equals: sameTarget },
  );

  const ready = () => detailTarget() !== null && currentTrace() !== null && !loading() && !failed();

  async function resolveTarget(
    run: string,
    target: DirectInspectTarget,
    gen: number,
    current: RunTraceResult,
  ) {
    if (disposed || gen !== generation) return;
    const resolveGen = ++targetGeneration;
    const isCurrent = () => !disposed && gen === generation && resolveGen === targetGeneration;
    if (target.kind === "usage") {
      setFailed(false);
      return;
    }
    const actionId = target.action;
    if (findTraceAction(current, actionId) !== undefined) {
      setFailed(false);
      return;
    }
    setFailed(false);
    const located = await locateTraceAction(props.commands, run, actionId, current, {
      order: actionOrder,
      isCurrent,
      onPage: (nextTrace) => {
        if (isCurrent()) setTrace(nextTrace);
      },
      onError: () => {
        if (isCurrent()) setFailed(true);
      },
    });
    if (!isCurrent()) return;
    if (located === null) {
      const refreshKey = `${run}\u0000${actionId}`;
      if (current.run.status === "running" && refreshAttemptedFor !== refreshKey) {
        refreshAttemptedFor = refreshKey;
        void loadRun(run);
        return;
      }
      setFailed(true);
      return;
    }
    setTrace(located.trace);
    setFailed(false);
  }

  async function loadRun(run: string) {
    const gen = ++generation;
    targetGeneration += 1;
    loadedRun = run;
    setTraceForRun(run, null);
    setLoading(true);
    setFailed(false);
    setLightbox(null);
    setConversation(null);
    actionOrder = new Map();
    detailCache = new Map();
    processCache = new Map();
    try {
      const next = await fetchInitialRunTrace(props.commands, run);
      if (disposed || gen !== generation) return;
      recordActionOrder(actionOrder, next, "backward", {});
      setTraceForRun(run, next);
      setLoading(false);
      const latest = untrack(() => props.target);
      await resolveTarget(run, latest, gen, next);
    } catch {
      if (disposed || gen !== generation) return;
      setLoading(false);
      setFailed(true);
    }
  }

  function setTraceForRun(run: string, next: RunTraceResult | null) {
    setTraceRun(next === null ? null : run);
    setTrace(next);
  }

  createEffect(
    () => ({ run: props.run, target: props.target }),
    ({ run, target }) => {
      if (run !== loadedRun) {
        refreshAttemptedFor = null;
        void loadRun(run);
        return;
      }
      const current = untrack(currentTrace);
      if (current === null) {
        if (!untrack(loading)) void loadRun(run);
        return;
      }
      if (untrack(loading)) return;
      setFailed(false);
      void resolveTarget(run, target, generation, current);
    },
  );

  function retry() {
    void loadRun(props.run);
  }

  const skeletonTitle = () =>
    props.target.kind === "usage" ? t("runDetails.usage") : t("runDetails.title");

  const Skeleton = () => (
    <DialogShell
      class="run-detail-sheet"
      layerClass="run-detail-sheet-layer"
      rawBody
      hideClose={false}
      inertSiblings={narrow()}
      closeLabel={t("common.close")}
      labelledBy={titleId}
      data-run-detail-sheet={props.target.kind}
      restoreFocus={() => props.opener ?? undefined}
      onClose={props.onClose}
      headerContent={() => (
        <div class="run-detail-sheet__head">
          <span class="run-detail-sheet__grabber" aria-hidden="true" />
          <div class="run-detail-sheet__title-row">
            <Icon name="gear" size="sm" class="run-detail-sheet__mark" />
            <h2 class="run-detail-sheet__title" id={titleId}>
              {skeletonTitle()}
            </h2>
          </div>
        </div>
      )}
    >
      <div class="run-detail-sheet__body">
        <Show
          when={failed()}
          fallback={<LoadingState class="run-detail-sheet__loading" label={t("common.loading")} />}
        >
          <div class="run-detail-sheet__error" role="alert">
            <span>{t("runDetails.loadFailed")}</span>
            <Button variant="ghost" size="sm" onClick={retry}>
              {t("runDetails.retry")}
            </Button>
          </div>
        </Show>
      </div>
    </DialogShell>
  );

  return (
    <>
      <Show when={conversation() === null}>
        <Show when={ready()} fallback={<Skeleton />}>
          <Show keyed when={detailTarget()}>
            {(target) => (
              <Show when={currentTrace()}>
                {(shown) => (
                  <RunDetailSheet
                    run={untrack(() => props.run)}
                    commands={props.commands}
                    target={target}
                    trace={shown()}
                    approvalCard={null}
                    cache={detailCache}
                    processCache={processCache}
                    opener={() => props.opener ?? undefined}
                    stepBackRef={props.stepBackRef}
                    ownHistory={false}
                    onViewFullRun={props.onViewFullRun}
                    onClose={props.onClose}
                    onOpenConversation={(next, replaceHistory) =>
                      setConversation({ target: next, replaceHistory })
                    }
                    onOpenApproval={() => {}}
                    onImage={(images, index) => setLightbox({ images, index })}
                  />
                )}
              </Show>
            )}
          </Show>
        </Show>
      </Show>
      <Show when={lightbox()} keyed>
        {(current) => (
          <FileLightbox
            images={current.images}
            index={current.index}
            onClose={() => setLightbox(null)}
          />
        )}
      </Show>
      <Show when={conversation()} keyed>
        {(entry) => (
          <CodingConversationView
            commands={props.commands}
            computer={entry.target.computer}
            sessionId={entry.target.sessionId}
            focusProcessSessionId={entry.target.sessionId}
            seed={entry.target.item}
            mobile={narrow()}
            replaceHistory={entry.replaceHistory}
            hasParent
            computerName={
              entry.target.computerName ??
              computerNameOf(entry.target.computer, props.computers, undefined) ??
              undefined
            }
            restoreFocus={() => props.opener ?? undefined}
            onBack={() => setConversation(null)}
            onClose={() => {
              setConversation(null);
              props.onClose();
            }}
          />
        )}
      </Show>
    </>
  );
}
