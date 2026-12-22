import { createMemo, For } from "solid-js";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import type { ComputersViewContext } from "./types";

// A desktop or terminal can finish pairing on another device. The list knows
// the owner, not which pairing attempt produced a row. Offer the new record
// by name instead of navigating away or assuming that it is already online.
export default function ComputerArrival(props: { ctx: ComputersViewContext }) {
  const { model, props: section } = props.ctx;
  const paired = createMemo(() =>
    model.managed().filter((c) => c.kind === "local" && c.paired && c.owner === section.account.id),
  );
  const baseline = createMemo<Set<string> | undefined>((known) => {
    if (known || section.status !== "ready") return known;
    return new Set(paired().map((c) => c.id));
  });
  const arrivals = () => {
    const existing = baseline();
    return existing ? paired().filter((c) => !existing.has(c.id)) : [];
  };
  return (
    <div class="computer-arrival" role="status">
      <For each={arrivals()}>
        {(computer) => (
          <Button
            icon="monitor"
            iconEnd="chevron-right"
            variant="soft"
            wide
            disabled={section.busy}
            onClick={() => props.ctx.revealComputer(computer.id)}
          >
            {t("settings.computers.add.arrived", { name: model.displayName(computer) })}
          </Button>
        )}
      </For>
    </div>
  );
}
