// The Boards page's public API: what the shell reads.
import { lazy } from "solid-js";

export { type BoardsStatus, createBoardsStore } from "./model/boards";
export type { AllTasksViewProps, BoardScopeMenuProps, TaskDialogProps } from "./model/taskDialog";
export type { BoardSection } from "./ui/BoardsPage";
// The Boards surfaces are cold paths: their views and styles load when opened.
export const BoardFormSheet = lazy(() => import("./ui/BoardFormSheet"));
export const BoardsPage = lazy(() => import("./ui/BoardsPage"));
export const TaskDialog = lazy(() => import("./ui/TaskDialog"));
