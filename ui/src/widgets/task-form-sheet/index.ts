import { lazy } from "solid-js";

export type { TaskFormResult } from "./ui/TaskFormSheet";

const TaskFormSheet = lazy(() => import("./ui/TaskFormSheet"));

export { TaskFormSheet, TaskFormSheet as default };
