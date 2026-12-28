import { Match, Switch } from "solid-js";
import type { BoardView, FileSummary, Group, TaskView } from "@/shared/api";
import CardPlaceholder from "@/shared/ui/CardPlaceholder";
import { WIDGET_CARD_KIND } from "../model/widgetCardReference";
import ActionBarCard, { type ActionBarCardProps } from "./ActionBarCard";
import { ACTION_CARD_KIND } from "./actionCardReference";
import InlineWidgetCard, { type InlineWidgetCardProps } from "./InlineWidgetCard";
import InvitationCard from "./InvitationCard";
import { INVITATION_CARD_KIND } from "./invitationCardReference";
import TaskRefCard, { type TaskRefCardProps } from "./TaskRefCard";
import { TASK_CARD_KIND } from "./taskRefCardReference";
import ViewCard from "./ViewCard";
import { VIEW_CARD_KIND } from "./viewCardReference";

interface MessageCardProps extends InlineWidgetCardProps {
  files: Record<string, FileSummary>;
  peopleEvents?: number;
  tasks?: TaskView[];
  groups?: Group[];
  boards?: BoardView[];
  liveTaskOf?: (task: string) => TaskView | null | undefined;
  onOpenTaskRef?: TaskRefCardProps["onOpen"];
  onOpenAction?: ActionBarCardProps["onOpen"];
}

// The surrounding conversation owns permissions, the reply target and the draft.
export default function MessageCardRenderer(props: MessageCardProps) {
  const taskOf = (id: string) =>
    props.liveTaskOf?.(id) ?? props.tasks?.find((task) => task.task === id);
  return (
    <Switch fallback={<CardPlaceholder kind={props.card.kind} />}>
      <Match when={props.card.kind === TASK_CARD_KIND}>
        <TaskRefCard
          card={props.card}
          liveState={(ref) => taskOf(ref.task)?.state}
          liveTitle={(ref) => taskOf(ref.task)?.title}
          groupName={(id) =>
            props.groups?.find((group) => group.id === id)?.name ??
            props.boards?.find((board) => board.board === id)?.name
          }
          onOpen={props.onOpenTaskRef}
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
