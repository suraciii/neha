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
  /** Older ended processes exist beyond the rows the host holds. */
  hasEarlier?: Accessor<boolean>;
  /** A read for older ended processes is in flight. */
  loadingEarlier?: Accessor<boolean>;
  /** Reads the next older page of ended processes. */
  onLoadEarlier?: () => void;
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
              hasEarlier={props.hasEarlier?.() === true}
              loadingEarlier={props.loadingEarlier?.() === true}
              onLoadEarlier={props.onLoadEarlier}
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
                selectedKey={props.state.readerLiveEntry()?.key ?? switcher().selectedKey}
                group={props.group}
                botPicture={props.botPicture}
                loading={props.loading()}
                failure={props.failure()}
                onRetry={props.onRetry}
                hasEarlier={props.hasEarlier?.() === true}
                loadingEarlier={props.loadingEarlier?.() === true}
                onLoadEarlier={props.onLoadEarlier}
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
        {(current) => {
          const entry = () => props.state.readerLiveEntry() ?? current().entry;
          const focusProcessSessionId = () => {
            const state = current();
            if (!state.focusTurnExplicit) return undefined;
            const turns = entry().turns;
            if (turns.length <= 1) return undefined;
            const last = turns[turns.length - 1];
            if (last?.session_id === state.focusTurnId && last.status === "running") {
              return undefined;
            }
            return state.focusTurnId;
          };
          return (
            <CodingConversationView
              commands={props.commands}
              computer={entry().computer}
              sessionId={current().focusTurnId}
              focusProcessSessionId={focusProcessSessionId()}
              seed={
                entry().turns.find((turn) => turn.session_id === current().focusTurnId) ??
                entry().turns[entry().focusIndex] ??
                null
              }
              title={entry().title}
              botName={entry().botName ?? undefined}
              computerName={entry().computerName ?? undefined}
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
          );
        }}
      </Show>
    </>
  );
}
