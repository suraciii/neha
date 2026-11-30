// The chat page's state: the Chats and their active surface, the Run it
// follows, the cards that wait for an answer, and the Bot details panel.

import type {
  Approval,
  Bot,
  Chat,
  ChatStatus,
  Computer,
  FileSummary,
  McpServer,
  MemoryList,
  Message,
  Preview,
  Rule,
  RunProgress,
  RunWait,
  Skill,
  User,
  VaultRequest,
} from "@/shared/api/wire";

import { emptyMemories } from "./panels";
import type { ChatRuns } from "./runs";

export interface ChatState {
  bots: Bot[];
  chats: Chat[];
  previews: Record<string, Preview>;
  activeChat: Chat | null;
  messages: Message[];
  files: Record<string, FileSummary>;
  // The active Chat's approval cards, oldest first: those still waiting and
  // the ones answered on this page.
  approvals: Approval[];
  // The active Chat's credential request cards, oldest first: those still
  // waiting and the ones answered on this page.
  credentials: VaultRequest[];
  activeBot: Bot | null;
  activeComputer: Computer | null;
  // A command (upload or send) is in flight; the composer waits for it.
  submitting: boolean;
  // The followed Run's stop is on its way to the Space.
  stopping: boolean;
  // The followed Run waits; the Chat shows the place it holds.
  queue: RunProgress | null;
  // What each Chat is doing, from the Space's projection and the record's
  // live events. A Chat the record has not touched is idle.
  runs: Record<string, ChatRuns>;
  // The Chats that received a Bot Message while another Chat was on screen.
  unread: Record<string, boolean>;
  // The composer's draft for each Chat, by Chat. A draft is the client's own
  // state: the Space record holds no draft, and a File picked in the composer
  // belongs to none.
  drafts: Record<string, string>;
  // How many edits the User made to each Chat's draft. A send that sent nothing
  // puts its text back only while this count has not moved, so text the User
  // wrote since is never overwritten.
  draftEdits: Record<string, number>;
  // The approvals that still wait for the User, by approval. Each one is its
  // own entry, so a Chat with two of them needs two answers.
  pending: Record<string, Approval>;
  // The credential requests that still wait for the User, by request. Each one
  // is its own entry, so a Chat with two of them needs two answers.
  requests: Record<string, VaultRequest>;
  // The approval whose answer is on its way to the Space.
  deciding: string | null;
  // The credential request whose answer is on its way to the Space.
  answering: string | null;
  // Why a Run waits for the User's screen, by Run: its screen is held, or it
  // asked the User to take control. The record names each wait, so the page
  // can say why a Chat waits without reading it again.
  waits: Record<string, RunWait>;
  // The takeover request whose answer is on its way to the Space.
  takeover: string | null;
  // The Bot details panel: the Bot on screen, the Computer it works on, the
  // Computers it may move to, the rules that hold it, the memory it keeps, and
  // the Users, skills, and MCP servers the panel names.
  pageBot: Bot | null;
  pageComputer: Computer | null;
  computers: Computer[];
  rules: Rule[];
  memories: MemoryList;
  pageUsers: User[];
  pageSkills: Skill[];
  pageMcps: McpServer[];
}

export function emptyChatState(): ChatState {
  return {
    bots: [],
    chats: [],
    previews: {},
    activeChat: null,
    messages: [],
    files: {},
    approvals: [],
    credentials: [],
    activeBot: null,
    activeComputer: null,
    submitting: false,
    stopping: false,
    queue: null,
    runs: {},
    unread: {},
    drafts: {},
    draftEdits: {},
    pending: {},
    requests: {},
    deciding: null,
    answering: null,
    waits: {},
    takeover: null,
    pageBot: null,
    pageComputer: null,
    computers: [],
    rules: [],
    memories: emptyMemories(),
    pageUsers: [],
    pageSkills: [],
    pageMcps: [],
  };
}
