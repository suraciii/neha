// The Boards page's public API: what the shell reads.
import { lazy } from "solid-js";

export {
  type BoardConfirmCopy,
  type BoardMenuAction,
  type BoardMenuIcon,
  type BoardMenuItem,
  type BoardMenuOptions,
  boardConfirmCopy,
  boardMenuItems,
} from "./model/boardMenu";
export { type BoardsStatus, createBoardsStore } from "./model/boards";
export { boardCommandError } from "./model/errors";
export type { AllTasksViewProps, BoardScopeMenuProps, TaskDialogProps } from "./model/taskDialog";
// The Boards surfaces are cold paths: their views and styles load when opened.
export {
  type BoardConfirmDialogProps,
  default as BoardConfirmDialog,
} from "./ui/BoardConfirmDialog";
export type { BoardSection } from "./ui/BoardsPage";
export const BoardFormSheet = lazy(() => import("./ui/BoardFormSheet"));
export const BoardInfoDialog = lazy(() => import("./ui/BoardInfoDialog"));
export const BoardsPage = lazy(() => import("./ui/BoardsPage"));
export const BoardSettingsSheet = lazy(() => import("./ui/BoardSettingsSheet"));
export const TaskDialog = lazy(() => import("./ui/TaskDialog"));
