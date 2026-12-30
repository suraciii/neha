import type { JSX } from "@solidjs/web";
import { createContext, useContext } from "solid-js";
import type { ChatViewProps } from "./props";

// The Chat page's private context. ChatView owns the five ports ChatPage
// assembled and hands them to its own surfaces — the header, the stream, the
// composer, the Thread view, the Screen, and the overlays — so a child reads
// the shared Conversation/workspace state and common actions directly instead
// of receiving a flat copy of ChatViewProps. A Group Thread provides a nested
// value that overrides only its own Conversation port.
const ChatViewContext = createContext<ChatViewProps | null>(null);

export function ChatViewProvider(props: { value: ChatViewProps; children: JSX.Element }) {
  return <ChatViewContext value={props.value}>{props.children}</ChatViewContext>;
}

export function useChatView(): ChatViewProps {
  const value = useContext(ChatViewContext);
  if (value === null) {
    throw new Error("useChatView must be used inside a ChatViewProvider");
  }
  return value;
}
