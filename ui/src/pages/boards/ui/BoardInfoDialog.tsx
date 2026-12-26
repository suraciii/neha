import { For, Show } from "solid-js";
import type { BoardView, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import { dateTimeLabel } from "@/shared/lib/format";
import Badge from "@/shared/ui/Badge";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import "./BoardsPage.css";

interface BoardInfoDialogProps {
  board: BoardView;
  users: User[];
  // A one-person Local Deployment keeps the owner line out of the metadata.
  soloLocal?: boolean;
  onClose: () => void;
}

// Read-only Board information, shared by a Board row menu and the Boards
// index. A reader who cannot manage a Board still learns who owns it, when it
// was made, what it is for, and whether it is archived.
export default function BoardInfoDialog(props: BoardInfoDialogProps) {
  const ownerName = () =>
    props.users.find((known) => known.id === props.board.owner)?.display_name ?? t("group.member");

  return (
    <DialogShell
      title={t("boards.info.title")}
      closeLabel={t("common.close")}
      size="sm"
      onClose={props.onClose}
    >
      <div class="board-view__info">
        <div class="board-view__info-head">
          <span class="board-view__info-icon" aria-hidden="true">
            <Icon name="kanban" size="md" />
          </span>
          <div class="board-view__info-titles">
            <strong class="board-view__info-name">{props.board.name}</strong>
            <p class="board-view__info-line">
              <Show when={!props.soloLocal}>{ownerName()} · </Show>
              {t("boards.created", { when: dateTimeLabel(props.board.created) })}
            </p>
          </div>
        </div>
        <Show when={props.board.description}>
          {(description) => <p class="board-view__info-description">{description()}</p>}
        </Show>
        <Show when={props.board.archived || props.board.tags.length > 0}>
          <div class="board-view__tags">
            <Show when={props.board.archived}>
              <Badge tone="accent">{t("boards.archived")}</Badge>
            </Show>
            <For each={props.board.tags}>{(tag) => <Badge>{tag}</Badge>}</For>
          </div>
        </Show>
      </div>
    </DialogShell>
  );
}
