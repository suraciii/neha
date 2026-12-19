// The Chat shell's visibility rules: when setup or a conversation owns the
// main area, when the Bot details panel replaces it, and which layout classes
// the signed-in frame carries. The route owns the view; this module owns what
// that view means for the Chat surface.
import type { Accessor } from "solid-js";
import type { WorkspaceRead } from "@/app/model/store";
import type { ShellView } from "@/app/shell/Roster";
import type { ChatState } from "@/pages/chat";

export interface ChatShellDeps {
  chat: Pick<ChatState, "bots" | "chats" | "groups" | "activeChat" | "activeGroup">;
  workspace: Accessor<WorkspaceRead>;
  // A Space with a default Model can already run a Bot. The client must not
  // ask for a Provider or a first Bot there; the roster and its empty state
  // own the surface until a Conversation opens.
  hasDefaultModel: Accessor<boolean>;
  view: Accessor<ShellView>;
  // The shell's own viewer for a Page whose Chat, Group, and Board are gone.
  // It is a detail over the main area even from the roster's home surface.
  strayPage: Accessor<string | null>;
}

export interface ChatShell {
  needsSetup: Accessor<boolean>;
  showChat: Accessor<boolean>;
  showManage: Accessor<boolean>;
  chatView: Accessor<boolean>;
  chatSurface: Accessor<boolean>;
  shellClass: Accessor<string>;
}

export function createChatShell({
  chat,
  workspace,
  hasDefaultModel,
  view,
  strayPage,
}: ChatShellDeps): ChatShell {
  // A Space with a Chat keeps it even when its last Provider goes: the Chat is
  // where the refusal that follows is shown, not a first-run setup. A Group is
  // a conversation in its own right, so a Space with only Groups is not a
  // first-run Space.
  // A Space is new only after its lists were read: an empty answer caused by a
  // failed read is a read failure, never first-run setup. A Space with a
  // default Model is not new even when its lists hold no Chat yet: setup is
  // only the Provider step, and that step is already satisfied.
  const needsSetup = () =>
    workspace() === "ready" &&
    !hasDefaultModel() &&
    chat.chats.length === 0 &&
    chat.groups.length === 0;
  const showChat = () =>
    !needsSetup() &&
    (chat.activeGroup !== null || (chat.activeChat !== null && chat.bots.length > 0));
  const libraryView = () => view() === "plugins";
  // Plugins covers the conversation. Keep its draft, reading position and
  // Computer panel mounted even when the directory expands into the main area.
  const chatView = () => view() === "chats" || view() === "bot-overview" || libraryView();
  // The Bot details panel is a surface of its own; the Chat behind it is the
  // screen it was opened from. The panel is the surface while the view is the
  // Bot's, its own read or not: a phone shows it alone, loading state included.
  const showManage = () => view() === "bots";
  const showDetail = () => showChat() || !chatView() || strayPage() !== null;
  // The setup view fills the main area too, so the roster is the one hidden.
  const showSetup = () => needsSetup() && chatView();
  // The conversation and its wide Computer panel belong to the Chat surface.
  const chatSurface = () => showChat() && chatView();
  // The shell's classes: the detail and setup surfaces main's layout gives the
  // main area, plus the library shell a narrow viewport fills with the view and
  // the Chat's own row the Computer panel joins.
  const shellClass = () => {
    const library = libraryView();
    const detail = showDetail() ? " app--detail" : "";
    const setup = showSetup() ? " app--setup" : "";
    const chat = chatSurface() ? " app--chat" : "";
    return `app${detail}${setup}${library ? " app--library" : ""}${chat}`;
  };

  return { needsSetup, showChat, showManage, chatView, chatSurface, shellClass };
}
