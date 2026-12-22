// The one Board row menu: the roster and the Boards index build the same items
// and permission decisions, so an action never appears on one row and not the
// other. The owner's Delete is always last and set apart; a personal Local
// Deployment has no one to share with, and an archived Board offers Restore
// instead of Archive.
import type { Account, BoardView } from "@/shared/api";
import { t } from "@/shared/i18n";
import { canManageBoard } from "@/shared/lib/domain";

export type BoardMenuAction =
  "share" | "settings" | "info" | "mute" | "archive" | "restore" | "delete";

export type BoardMenuIcon = "users" | "gear" | "info" | "bell" | "inbox" | "repeat" | "trash";

export interface BoardMenuItem {
  action: BoardMenuAction;
  label: string;
  icon: BoardMenuIcon;
  danger?: boolean;
  // The owner's Delete follows a separator at the foot of the menu.
  separatorBefore?: boolean;
  // Kept focusable while a write settles, matching the shared menu grammar.
  disabled?: boolean;
}

export interface BoardMenuOptions {
  board: BoardView;
  account: Account;
  // A one-person Local Deployment has no human sharing surfaces.
  soloLocal?: boolean;
  muted: boolean;
  muteBusy?: boolean;
  actionBusy?: boolean;
}

export function boardMenuItems(options: BoardMenuOptions): BoardMenuItem[] {
  const { board, account, muted } = options;
  const manage = canManageBoard(board, account);
  const items: BoardMenuItem[] = [];
  if (manage) {
    if (options.soloLocal !== true) {
      items.push({ action: "share", label: t("boards.share"), icon: "users" });
    }
    items.push({ action: "settings", label: t("boards.settings.title"), icon: "gear" });
  } else {
    items.push({ action: "info", label: t("boards.info"), icon: "info" });
  }
  items.push({
    action: "mute",
    label: muted ? t("boards.unmute") : t("boards.mute"),
    icon: "bell",
    disabled: options.muteBusy === true,
  });
  if (manage) {
    if (board.archived) {
      items.push({
        action: "restore",
        label: t("boards.restore"),
        icon: "repeat",
        disabled: options.actionBusy === true,
      });
    } else {
      items.push({
        action: "archive",
        label: t("boards.archive"),
        icon: "inbox",
        disabled: options.actionBusy === true,
      });
    }
  }
  if (board.owner === account.id) {
    items.push({
      action: "delete",
      label: t("boards.delete"),
      icon: "trash",
      danger: true,
      separatorBefore: true,
      disabled: options.actionBusy === true,
    });
  }
  return items;
}

export interface BoardConfirmCopy {
  title: string;
  message: string;
  confirmLabel: string;
  danger: boolean;
}

// The copy for the one confirmation a Board's lifecycle actions share.
export function boardConfirmCopy(action: "archive" | "delete", name: string): BoardConfirmCopy {
  if (action === "archive") {
    return {
      title: t("boards.archive"),
      message: t("boards.archiveConfirm", { name }),
      confirmLabel: t("boards.archive"),
      danger: false,
    };
  }
  return {
    title: t("boards.delete"),
    message: t("boards.deleteConfirm", { name }),
    confirmLabel: t("boards.delete"),
    danger: true,
  };
}
