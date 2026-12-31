import type { JSX } from "@solidjs/web";
import type { Accessor } from "solid-js";
import { createSignal, createUniqueId, For, onCleanup, Show } from "solid-js";
import type { BotActiveRunsResult, Commands, RunListItem } from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon, { type IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";
import {
  type ActiveGroup,
  type ActiveWorkController,
  type ActiveWorkFocus,
  activeCounts,
  activeGroupOf,
  canAdjustLimit,
  conversationName,
  originTag,
  queueDetail,
  runDurationMs,
  runsOfGroup,
  runTitle,
  shortDuration,
  stepLabel,
  waitingIcon,
  waitingLabel,
} from "../../model/activeWork";
import "./ActiveWork.css";

interface ActiveWorkListProps {
  data: BotActiveRunsResult;
  commands: Commands;
  activeWork: Pick<ActiveWorkController, "removeRun" | "refresh">;
  offline: boolean;
  current?: ActiveWorkFocus | null;
  isAdmin: boolean;
  now?: Accessor<number>;
  onOpenConversation: (run: RunListItem, trigger: HTMLElement) => void;
  onOpenTrace: (run: RunListItem, trigger: HTMLElement) => void;
  onOpenLimit?: () => void;
  fallbackFocus?: () => HTMLElement | undefined;
}

const GROUP_ORDER: ActiveGroup[] = ["waiting", "running", "queued"];

function groupLabel(group: ActiveGroup): string {
  if (group === "waiting") return t("active.count.waiting");
  if (group === "running") return t("active.count.running");
  return t("active.count.queued");
}

function rowDescription(run: RunListItem): string {
  const group = activeGroupOf(run);
  if (group === "waiting") return waitingLabel(run.waiting_kind);
  if (group === "queued") return queueDetail(run).text;
  return stepLabel(run);
}

function isCurrentRun(run: RunListItem, current: ActiveWorkFocus | null | undefined): boolean {
  if (!current) return false;
  return run.chat === current.chat && (run.thread_id ?? null) === current.thread;
}

function RowMenu(props: {
  run: RunListItem;
  offline: boolean;
  title: string;
  onTrace: (trigger: HTMLElement) => void;
  onArmStop: () => void;
  onCancelQueued: () => void;
}) {
  const [open, setOpen] = createSignal(false);
  const menuId = createUniqueId();
  let trigger: HTMLButtonElement | undefined;
  const group = () => activeGroupOf(props.run);
  const canView = () => props.run.can_view_process !== false && group() !== "queued";
  const canStop = () => props.run.can_stop === true && !props.offline;
  const items = (): {
    key: string;
    label: string;
    icon: IconName;
    danger?: boolean;
    action: () => void;
  }[] => {
    if (props.offline) return [];
    if (group() === "queued") {
      return canStop()
        ? [
            {
              key: "cancel",
              label: t("active.action.cancel"),
              icon: "x",
              danger: true,
              action: props.onCancelQueued,
            },
          ]
        : [];
    }
    const list: {
      key: string;
      label: string;
      icon: IconName;
      danger?: boolean;
      action: () => void;
    }[] = [];
    if (canView()) {
      list.push({
        key: "trace",
        label: t("active.action.details"),
        icon: "clock",
        action: () => props.onTrace(trigger as HTMLButtonElement),
      });
    }
    if (group() === "running" && canStop()) {
      list.push({
        key: "stop",
        label: t("chat.stop"),
        icon: "stop",
        danger: true,
        action: props.onArmStop,
      });
    }
    return list;
  };
  return (
    <>
      <Show when={items().length > 0}>
        <IconButton
          ref={(element) => {
            trigger = element;
          }}
          icon="more"
          size="sm"
          variant="ghost"
          class="active-row__more"
          label={t("active.more.named", { title: props.title })}
          title={t("active.more")}
          ariaHasPopup="menu"
          ariaExpanded={open()}
          ariaControls={open() ? menuId : undefined}
          onClick={() => setOpen(!open())}
        />
        <MenuPanel
          anchor={trigger}
          open={open()}
          id={menuId}
          label={t("active.more.named", { title: props.title })}
          align="end"
          minWidth={160}
          maxWidth={240}
          onClose={() => setOpen(false)}
        >
          <For each={items()}>
            {(item) => (
              <MenuItem
                label={item.label}
                icon={item.icon}
                danger={item.danger}
                onSelect={() => {
                  if (item.key === "stop" || item.key === "cancel") {
                    setOpen(false);
                    item.action();
                  } else {
                    item.action();
                  }
                }}
              />
            )}
          </For>
        </MenuPanel>
      </Show>
    </>
  );
}

function ActiveRow(props: {
  run: RunListItem;
  now: number;
  offline: boolean;
  current: boolean;
  commands: Commands;
  activeWork: Pick<ActiveWorkController, "removeRun" | "refresh">;
  onOpenConversation: (trigger: HTMLElement) => void;
  onOpenTrace: (trigger: HTMLElement) => void;
  fallbackFocus?: () => HTMLElement | undefined;
}) {
  const [confirming, setConfirming] = createSignal(false);
  let openButton: HTMLButtonElement | undefined;
  const title = () => runTitle(props.run);
  const duration = () => shortDuration(runDurationMs(props.run, props.now));
  const group = () => activeGroupOf(props.run);
  const origin = () => originTag(props.run);
  const waitingText = () => waitingLabel(props.run.waiting_kind);
  const description = () => rowDescription(props.run);
  const ariaLabel = () =>
    [
      title(),
      duration(),
      description(),
      origin()?.label ?? "",
      conversationName(props.run),
      props.current ? t("active.here") : "",
    ]
      .filter((part) => part !== "")
      .join(" · ");

  async function stop(): Promise<void> {
    try {
      await props.commands.command("run_stop", { run: props.run.run });
      props.activeWork.removeRun(props.run);
      setConfirming(false);
    } catch {
      setConfirming(false);
      queueMicrotask(() => openButton?.focus());
    }
  }

  async function cancelQueued(): Promise<void> {
    try {
      await props.commands.command("run_stop", { run: props.run.run });
      props.activeWork.removeRun(props.run);
    } catch {
      // Keep the row; the next Run tick reconciles the authoritative state.
    }
  }

  const stepContent = (): JSX.Element => {
    if (group() === "waiting") {
      return (
        <span class="active-row__wait">
          <Icon name={waitingIcon(props.run.waiting_kind)} size="sm" />
          {waitingText()}
        </span>
      );
    }
    if (group() === "queued") {
      const detail = queueDetail(props.run);
      return (
        <span class="active-row__step">
          {detail.icon ? <Icon name={detail.icon} size="sm" /> : null}
          {detail.text}
        </span>
      );
    }
    return <span class="active-row__step">{stepLabel(props.run)}</span>;
  };

  return (
    <div
      class={`active-row${props.current ? " active-row--current" : ""}${confirming() ? " active-row--confirm" : ""}`}
      data-active-run={props.run.run}
    >
      <Show when={!confirming()}>
        <button
          ref={openButton}
          type="button"
          class="active-row__open"
          aria-label={ariaLabel()}
          aria-current={props.current ? "location" : undefined}
          onClick={(event) => props.onOpenConversation(event.currentTarget)}
        >
          <span class="active-row__line1">
            <span class="active-row__title">{title()}</span>
            <Show when={duration() !== ""}>
              <time class="active-row__time">{duration()}</time>
            </Show>
          </span>
          <span class="active-row__sub">
            <Show when={props.current}>
              <span class="active-row__current">{t("active.here")}</span>
            </Show>
            {stepContent()}
            <Show when={origin()}>
              {(tag) => (
                <>
                  <span class="active-row__dot" aria-hidden="true">
                    ·
                  </span>
                  <span class="active-row__origin">
                    <Icon name={tag().icon} size="sm" />
                    {tag().label}
                  </span>
                </>
              )}
            </Show>
            <span class="active-row__dot" aria-hidden="true">
              ·
            </span>
            <span class="active-row__place">{conversationName(props.run)}</span>
          </span>
        </button>
        <RowMenu
          run={props.run}
          offline={props.offline}
          title={title()}
          onTrace={(trigger) => props.onOpenTrace(trigger)}
          onArmStop={() => setConfirming(true)}
          onCancelQueued={() => void cancelQueued()}
        />
      </Show>
      <Show when={confirming()}>
        <div class="active-row__line1">
          <span class="active-row__title">{title()}</span>
          <Show when={duration() !== ""}>
            <time class="active-row__time">{duration()}</time>
          </Show>
        </div>
      </Show>
      <InlineConfirm
        armed={confirming()}
        hiddenTrigger
        label={t("chat.stop")}
        hint={t("active.confirm.stop")}
        cancelLabel={t("common.cancel")}
        confirmLabel={t("chat.stop")}
        tone="danger"
        class="active-row__confirm"
        fallback={() => openButton ?? props.fallbackFocus?.()}
        onArm={() => setConfirming(true)}
        onCancel={() => setConfirming(false)}
        onConfirm={stop}
      />
    </div>
  );
}

// The one worklist every host shares: the desktop drawer, the mobile sheet,
// and the Activity subpage. It draws only non-empty groups, keeps the opaque
// count as one locked line, freezes mutations while offline, and offers the
// limit entry only to an online administrator when slots are full and work
// waits.
export default function ActiveWorkList(props: ActiveWorkListProps) {
  const [clock, setClock] = createSignal(Date.now());
  if (props.now === undefined) {
    const timer = setInterval(() => setClock(Date.now()), 1_000);
    onCleanup(() => clearInterval(timer));
  }
  const now = () => props.now?.() ?? clock();
  const counts = () => activeCounts(props.data);
  const groups = () => GROUP_ORDER.filter((group) => runsOfGroup(props.data, group).length > 0);
  const showLimit = () =>
    canAdjustLimit(props.data, props.isAdmin, props.offline) && props.onOpenLimit !== undefined;
  return (
    <div
      class={`active-work-list${props.offline ? " active-work-list--paused" : ""}`}
      data-active-work-list
    >
      <Show when={props.offline}>
        <p class="active-work-list__notice" role="status">
          <Icon name="wifi-off" size="sm" />
          <span>{t("active.offline")}</span>
        </p>
      </Show>
      <div class="active-work-list__body">
        <For each={groups()}>
          {(group) => {
            const rows = () => runsOfGroup(props.data, group);
            return (
              <section class={`active-group active-group--${group}`}>
                <h4 class="active-group__label">
                  <Show
                    when={group === "queued"}
                    fallback={
                      <span class={`active-mark active-mark--${group}`} aria-hidden="true" />
                    }
                  >
                    <Icon name="clock" size="sm" />
                  </Show>
                  <span>{groupLabel(group)}</span>
                  <span class="active-group__count">{rows().length}</span>
                </h4>
                <For each={rows()}>
                  {(run) => (
                    <ActiveRow
                      run={run}
                      now={now()}
                      offline={props.offline}
                      current={isCurrentRun(run, props.current)}
                      commands={props.commands}
                      activeWork={props.activeWork}
                      onOpenConversation={(trigger) => props.onOpenConversation(run, trigger)}
                      onOpenTrace={(trigger) => props.onOpenTrace(run, trigger)}
                      fallbackFocus={props.fallbackFocus}
                    />
                  )}
                </For>
              </section>
            );
          }}
        </For>
        <Show when={counts().total === 0}>
          <p class="active-work-list__notice">{t("active.empty")}</p>
        </Show>
        <Show when={props.data.opaque_busy_count > 0}>
          <div class="active-work-list__opaque">
            <Icon name="lock" size="sm" />
            <span>{t("active.other", { count: props.data.opaque_busy_count })}</span>
          </div>
        </Show>
      </div>
      <Show when={showLimit()}>
        <div class="active-work-list__foot">
          <button type="button" class="active-work-list__limit" onClick={props.onOpenLimit}>
            <Icon name="gear" size="sm" />
            <span>{t("active.limit", { limit: counts().limit })}</span>
            <Icon name="chevron-right" size="sm" />
          </button>
        </div>
      </Show>
    </div>
  );
}
