// One Computer's whole-machine background processes in its Settings detail
// page. The rows reuse the Peek's row, attribution, disclosure, and Stop
// controls, while the title carries the machine-wide reading. A Local or
// Hosted Computer shows this between its Bots and Permissions; an SSH Computer
// has no managed process sessions and omits it.
import { createEffect, createMemo, createSignal, createUniqueId, For, Show } from "solid-js";
import type { Commands, Computer } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  type BackgroundProcessItem,
  createProcessList,
  listedProcesses,
} from "@/shared/lib/computers";
import Icon from "@/shared/ui/Icon";
import {
  BackgroundProcessPeekRow,
  CodingConversationView,
  createProcessClock,
} from "@/widgets/background-processes";

export default function ComputerProcessesSection(props: {
  computer: Computer;
  commands: Commands;
}) {
  const titleId = createUniqueId();
  const list = createProcessList(props.commands, () => ({ computer: props.computer.id }));
  const rows = createMemo(() =>
    listedProcesses(list.items().filter((item) => item.computer === props.computer.id)),
  );
  const running = createMemo(() => rows().filter((item) => item.status === "running"));
  const ended = createMemo(() => rows().filter((item) => item.status !== "running"));
  const now = createProcessClock(running, () => false);
  const [expanded, setExpanded] = createSignal<string | null>(null);
  const [historyOpen, setHistoryOpen] = createSignal(false);
  const [conversation, setConversation] = createSignal<BackgroundProcessItem | null>(null);
  // With nothing running, the ended rows are the whole section: show them on
  // arrival instead of hiding the only history behind a fold.
  createEffect(
    () => (rows().length > 0 && running().length === 0 ? true : null),
    (onlyEnded) => {
      if (onlyEnded) setHistoryOpen(true);
    },
  );
  const openId = () => {
    const id = expanded();
    return id !== null && rows().some((item) => item.session_id === id) ? id : null;
  };
  const limit = () =>
    typeof props.computer.max_background_processes === "number"
      ? props.computer.max_background_processes
      : list.computerBackgroundLimit();
  const reading = () => {
    const current = limit();
    if (current !== null) {
      return t("chat.processes.peek.runningOfLimit", {
        running: running().length,
        limit: current,
      });
    }
    return running().length > 0
      ? t("chat.processes.peek.running", { count: running().length })
      : null;
  };

  return (
    <Show when={props.computer.kind !== "ssh" && (limit() !== null || rows().length > 0)}>
      <section class="computer-group computer-processes" aria-labelledby={titleId}>
        <div class="computer-processes__head">
          <h3 class="computer-section__title" id={titleId}>
            {t("settings.computers.processes.title")}
          </h3>
          <Show when={reading()}>
            {(value) => <span class="computer-processes__reading">{value()}</span>}
          </Show>
        </div>
        <Show when={rows().length > 0}>
          <div class="computer-processes__surface">
            <For each={running()}>
              {(item) => (
                <BackgroundProcessPeekRow
                  item={item}
                  commands={props.commands}
                  now={now()}
                  onChanged={list.refresh}
                  expanded={openId() === item.session_id}
                  onToggle={() =>
                    setExpanded(openId() === item.session_id ? null : item.session_id)
                  }
                  onOpenConversation={(opened) => setConversation(opened)}
                />
              )}
            </For>
            <Show when={ended().length > 0}>
              <button
                type="button"
                class="process-peek__fold"
                aria-expanded={historyOpen() ? "true" : "false"}
                onClick={() => setHistoryOpen((value) => !value)}
              >
                <Icon name={historyOpen() ? "chevron-up" : "chevron-down"} size="sm" />
                {t("chat.processes.peek.endedOnly")}
              </button>
              <Show when={historyOpen()}>
                <For each={ended()}>
                  {(item) => (
                    <BackgroundProcessPeekRow
                      item={item}
                      commands={props.commands}
                      now={now()}
                      onChanged={list.refresh}
                      expanded={openId() === item.session_id}
                      onToggle={() =>
                        setExpanded(openId() === item.session_id ? null : item.session_id)
                      }
                      onOpenConversation={(opened) => setConversation(opened)}
                    />
                  )}
                </For>
              </Show>
            </Show>
          </div>
        </Show>
        <Show when={conversation()} keyed>
          {(item) => (
            <CodingConversationView
              commands={props.commands}
              computer={item.computer}
              sessionId={item.session_id}
              seed={item}
              computerName={props.computer.name}
              hasParent
              onChanged={list.refresh}
              onBack={() => setConversation(null)}
              onClose={() => setConversation(null)}
            />
          )}
        </Show>
      </section>
    </Show>
  );
}
