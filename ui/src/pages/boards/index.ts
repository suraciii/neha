// The Boards page's public API: what the shell reads.
export { type BoardsStatus, createBoardsStore } from "./model/boards";
export { type BoardSection, default as BoardsPage } from "./ui/BoardsPage";
