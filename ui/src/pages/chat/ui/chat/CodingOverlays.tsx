// The chat's coding-conversation layers, mounted by the surface that owns them:
// the directory (over the host or beneath a reader), the switch picker over a
// reader, and the read-only conversation itself. Each layer keeps its own
// history step on phones and restores focus to the control that opened it.

import { type Accessor, Show } from "solid-js";
import type { BotPicture, Commands } from "@/shared/api";
import { CodingConversationView, CodingDirectory } from "@/widgets/background-processes";
import type { CodingState } from "./coding";

export interface CodingOverlaysProps {
  state: CodingState;
  commands: Commands;
  group: boolean;
  mobile: boolean;
  botPicture?: (botId: string) => BotPicture | null | undefined;
  loading: Accessor<boolean>;
  failure: Accessor<"offline" | "denied" | null>;
  onRetry: () => void;
  onChanged?: () => void;
  /** A stable control in the host Chat when the original trigger is gone. */
  fallbackFocus: () => HTMLElement | undefined;
}

export default function CodingOverlays(props: CodingOverlaysProps) {
  return (
    <>
      <Show when={props.state.directoryState()}>
        <Show when={props.state.directoryModel()}>
          {(model) => (
            <CodingDirectory
              directory={model()}
              mode="browse"
              group={props.group}
              botPicture={props.botPicture}
              loading={props.loading()}
              failure={props.failure()}
              onRetry={props.onRetry}
              onSelect={(entry) => props.state.selectFromDirectory(entry)}
              onClose={() => props.state.closeDirectory()}
              mobile={props.mobile}
              closing={props.state.closingLayer() === "directory"}
              restoreFocus={() => props.state.restoreFromDirectory() ?? props.fallbackFocus()}
            />
          )}
        </Show>
      </Show>
      <Show when={props.state.switcherState()}>
        {(switcher) => (
          <Show when={props.state.switcherModel()}>
            {(model) => (
              <CodingDirectory
                directory={model()}
                mode="switch"
                selectedKey={switcher().selectedKey}
                group={props.group}
                botPicture={props.botPicture}
                loading={props.loading()}
                failure={props.failure()}
                onRetry={props.onRetry}
                onSelect={(entry) => props.state.selectFromSwitcher(entry)}
                onClose={() => props.state.closeSwitcher()}
                mobile={props.mobile}
                closing={props.state.closingLayer() === "switcher"}
                restoreFocus={() => props.state.restoreFromSwitcher() ?? props.fallbackFocus()}
              />
            )}
          </Show>
        )}
      </Show>
      <Show when={props.state.reader()}>
        {(current) => (
          <CodingConversationView
            commands={props.commands}
            computer={current().entry.computer}
            sessionId={current().focusTurnId}
            seed={
              current().entry.turns.find((turn) => turn.session_id === current().focusTurnId) ??
              current().entry.turns[current().entry.focusIndex] ??
              null
            }
            title={current().entry.title}
            botName={current().entry.botName ?? undefined}
            computerName={current().entry.computerName ?? undefined}
            positionKey={current().positionKey}
            mobile={props.mobile}
            closing={props.state.closingLayer() === "reader"}
            hasParent={current().fromDirectory}
            onBack={current().fromDirectory ? () => props.state.backFromReader() : undefined}
            onClose={() => props.state.closeReader()}
            onSwitchConversation={
              props.state.canSwitch() ? () => props.state.openSwitcher() : undefined
            }
            onReturnToOrigin={() => props.state.returnFromReader()}
            returnLabel={props.state.readerReturnLabel()}
            onChanged={props.onChanged}
            restoreFocus={() => props.state.restoreAfterReader() ?? props.fallbackFocus()}
          />
        )}
      </Show>
    </>
  );
}
