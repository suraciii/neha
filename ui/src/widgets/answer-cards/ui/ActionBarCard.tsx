import { createEffect, createMemo, createSignal, createUniqueId, onCleanup, Show } from "solid-js";
import type { Card } from "@/shared/api";
import { t } from "@/shared/i18n";
import type { ActionTarget } from "@/shared/lib/navigation";
import Button from "@/shared/ui/Button";
import { CardPlaceholder } from "@/shared/ui/CardPlaceholder";
import Icon, { type IconName } from "@/shared/ui/Icon";
import { actionCardReference } from "./actionCardReference";
import "./ActionBarCard.css";

export interface ActionBarCardProps {
  card: Card;
  // Navigates to the target. Returns a quiet notice when the target cannot be
  // opened on this client; the bar shows it in place. Never a write.
  onOpen: (target: ActionTarget) => Promise<string | null> | string | null;
}

const SETTINGS_ICONS: Record<Extract<ActionTarget, { kind: "settings" }>["section"], IconName> = {
  preferences: "contrast",
  models: "cpu",
  computers: "monitor",
  channels: "qr",
  approvals: "shield",
  usage: "chart",
  vault: "lock",
  account: "shield",
  general: "gear",
  members: "users",
  labs: "sparkles",
};

function targetIcon(target: ActionTarget): IconName {
  switch (target.kind) {
    case "settings":
      return SETTINGS_ICONS[target.section];
    case "remote_access":
      return "globe";
    case "plugins":
      return "grid";
    case "automations":
      return "repeat";
    case "board":
      return "columns";
    case "group":
      return "users";
  }
}

// The real address an Add URL action would preview. The Model's label and
// description sit beside it, so the address is never the only thing that can
// be trusted about the destination.
function addUrlOf(target: ActionTarget): string | null {
  return target.kind === "plugins" && "add_url" in target ? target.add_url : null;
}

// One quiet single-line navigation bar: a light icon, the Model's label and
// optional description, and one Open button. A press only opens the panel or
// dialog the target names; it never submits a write on the User's behalf.
export default function ActionBarCard(props: ActionBarCardProps) {
  const reference = createMemo(() => actionCardReference(props.card));
  const [notice, setNotice] = createSignal<string | null>(null);
  const [opening, setOpening] = createSignal(false);
  const labelId = createUniqueId();
  const urlId = createUniqueId();
  const descriptionId = createUniqueId();
  let generation = 0;
  let disposed = false;

  createEffect(
    () => reference()?.target,
    () => {
      generation += 1;
      setNotice(null);
      setOpening(false);
    },
  );
  onCleanup(() => {
    disposed = true;
    generation += 1;
  });

  async function open(target: ActionTarget): Promise<void> {
    if (opening()) return;
    const current = ++generation;
    setOpening(true);
    setNotice(null);
    try {
      const said = await Promise.resolve(props.onOpen(target));
      if (disposed || current !== generation) return;
      if (typeof said === "string" && said !== "") setNotice(said);
    } catch {
      if (disposed || current !== generation) return;
      setNotice(t("action.targetUnavailable"));
    } finally {
      if (!disposed && current === generation) setOpening(false);
    }
  }

  function describedBy(target: ActionTarget, description: string | undefined): string {
    const ids = [labelId];
    if (addUrlOf(target) !== null) ids.push(urlId);
    if (description !== undefined) ids.push(descriptionId);
    return ids.join(" ");
  }

  return (
    <Show when={reference()} fallback={<CardPlaceholder kind={props.card.kind} />}>
      {(parsed) => (
        <article
          class="action-bar"
          data-action={parsed().target.kind}
          data-action-bar=""
          tabindex={-1}
        >
          <div class="action-bar__row">
            <Icon name={targetIcon(parsed().target)} size="sm" class="action-bar__icon" />
            <span class="action-bar__summary">
              <span class="action-bar__label" id={labelId}>
                {parsed().label}
              </span>
              <Show when={addUrlOf(parsed().target)}>
                {(url) => (
                  <span class="action-bar__url mono" id={urlId} data-action-url={url()} dir="ltr">
                    {url()}
                  </span>
                )}
              </Show>
              <Show when={parsed().description}>
                {(description) => (
                  <span class="action-bar__description" id={descriptionId}>
                    {description()}
                  </span>
                )}
              </Show>
            </span>
            <Button
              variant="quiet"
              size="sm"
              iconEnd="arrow-right"
              loading={opening()}
              disabled={opening()}
              ariaDescribedBy={describedBy(parsed().target, parsed().description)}
              onClick={() => void open(parsed().target)}
            >
              {t("chat.action.open")}
            </Button>
          </div>
          <Show when={notice()}>
            {(said) => (
              <p class="action-bar__notice" role="status">
                {said()}
              </p>
            )}
          </Show>
        </article>
      )}
    </Show>
  );
}
