import { type JSX, Portal } from "@solidjs/web";
import { type Accessor, createContext, Show, useContext } from "solid-js";

// Only the current section mounts its action. Keep its state and handlers with
// the section, but its control beside the title, outside the scrolling pane.
export const SettingsActionHost = createContext<Accessor<HTMLElement | undefined> | null>(null);

export default function SettingsAction(props: { children: JSX.Element }) {
  const host = useContext(SettingsActionHost);
  if (!host) return <>{props.children}</>;
  return <Show when={host()}>{(mount) => <Portal mount={mount()}>{props.children}</Portal>}</Show>;
}
