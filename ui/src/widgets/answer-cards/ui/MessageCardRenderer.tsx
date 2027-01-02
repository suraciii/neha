import { Match, Switch } from "solid-js";
import type {
  BoardView,
  FileSummary,
  Group,
  TaskStatusHydration,
  TaskView,
  WorkPlanSummary,
} from "@/shared/api";
import CardPlaceholder from "@/shared/ui/CardPlaceholder";
import {
  parseTaskDetailCardInput,
  TASK_DETAIL_CARD_KIND,
  TASK_LIST_CARD_KIND,
} from "../model/taskStatusCard";
import { WIDGET_CARD_KIND } from "../model/widgetCardReference";
import ActionBarCard, { type ActionBarCardProps } from "./ActionBarCard";
import { ACTION_CARD_KIND } from "./actionCardReference";
import InlineWidgetCard, { type InlineWidgetCardProps } from "./InlineWidgetCard";
import InvitationCard from "./InvitationCard";
import { INVITATION_CARD_KIND } from "./invitationCardReference";
import TaskDetailCard, { type TaskDetailCardProps } from "./TaskDetailCard";
import TaskListCard, { type TaskListCardProps } from "./TaskListCard";
import TaskRefCard, { type TaskRefCardProps } from "./TaskRefCard";
import { TASK_CARD_KIND, taskRefCardReference } from "./taskRefCardReference";
import ViewCard from "./ViewCard";
import { VIEW_CARD_KIND } from "./viewCardReference";

interface MessageCardProps extends InlineWidgetCardProps {
  files: Record<string, FileSummary>;
  peopleEvents?: number;
  tasks?: TaskView[];
  groups?: Group[];
  boards?: BoardView[];
  taskStatus?: TaskStatusHydration | null;
  messageAt?: string;
  currentChatBotId?: string | null;
  currentGroupId?: string | null;
  currentThreadId?: string | null;
  onOpenTaskRef?: TaskRefCardProps["onOpen"];
  onOpenTaskList?: TaskListCardProps["onViewAll"];
  onOpenTaskDetail?: TaskDetailCardProps["onOpen"];
  canOpenWaitInPlace?: TaskListCardProps["canOpenWaitInPlace"];
  workPlanOf?: (group: string, thread: string, task?: string) => WorkPlanSummary | null;
  onOpenAction?: ActionBarCardProps["onOpen"];
}

// The surrounding conversation owns permissions, the reply target and the draft.
export default function MessageCardRenderer(props: MessageCardProps) {
  const detailInput = () => parseTaskDetailCardInput(props.card);
  const detailInSameThread = () =>
    props.currentGroupId != null &&
    props.currentThreadId != null &&
    detailInput()?.group === props.currentGroupId &&
    detailInput()?.thread === props.currentThreadId;
  return (
    <Switch fallback={<CardPlaceholder kind={props.card.kind} />}>
      <Match when={props.card.kind === TASK_CARD_KIND}>
        <TaskRefCard
          card={props.card}
          hydration={
            props.taskStatus?.items.find(
              (entry) =>
                entry.kind === "task" && entry.task === taskRefCardReference(props.card)?.task,
            ) ?? null
          }
          currentChatBotId={props.currentChatBotId}
          groupName={(() => {
            const group = taskRefCardReference(props.card)?.group;
            if (!group) return undefined;
            return (
              props.groups?.find((known) => known.id === group)?.name ??
              props.boards?.find((known) => known.board === group)?.name
            );
          })()}
          inSameGroup={
            props.currentGroupId != null
              ? taskRefCardReference(props.card)?.group === props.currentGroupId
              : undefined
          }
          onOpen={props.onOpenTaskRef}
          workPlanOf={props.workPlanOf}
        />
      </Match>
      <Match when={props.card.kind === TASK_LIST_CARD_KIND}>
        <TaskListCard
          card={props.card}
          hydration={props.taskStatus}
          messageAt={props.messageAt}
          canOpenWaitInPlace={props.canOpenWaitInPlace}
          workPlanOf={props.workPlanOf}
          onOpen={props.onOpenTaskRef}
          onViewAll={props.onOpenTaskList}
        />
      </Match>
      <Match when={props.card.kind === TASK_DETAIL_CARD_KIND}>
        <TaskDetailCard
          card={props.card}
          hidden={props.taskStatus?.hidden === true}
          inSameThread={detailInSameThread()}
          onOpen={props.onOpenTaskDetail}
          hydration={
            props.taskStatus?.items.find(
              (entry) => entry.kind === "task" && entry.task === detailInput()?.task,
            ) ?? null
          }
        />
      </Match>
      <Match when={props.card.kind === INVITATION_CARD_KIND}>
        <InvitationCard card={props.card} peopleEvents={props.peopleEvents ?? 0} />
      </Match>
      <Match when={props.card.kind === ACTION_CARD_KIND}>
        <ActionBarCard
          card={props.card}
          onOpen={(target) => props.onOpenAction?.(target) ?? null}
        />
      </Match>
      <Match when={props.card.kind === VIEW_CARD_KIND}>
        <ViewCard card={props.card} files={props.files} onPrompt={props.onPrompt} />
      </Match>
      <Match when={props.card.kind === WIDGET_CARD_KIND}>
        <InlineWidgetCard
          card={props.card}
          messageId={props.messageId}
          canPromote={props.canPromote}
          onOpenPage={props.onOpenPage}
          onSend={props.onSend}
          onPrompt={props.onPrompt}
        />
      </Match>
    </Switch>
  );
}
