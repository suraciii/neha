import { createEffect, createSignal, Show } from "solid-js";
import { localComputerId as readLocalComputerId, spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import { Input } from "@/shared/ui/Field";

export interface FolderFieldProps {
  id?: string;
  name: string;
  ariaLabel: string;
  value: string;
  // The Computer whose folder this field names. The native picker opens only
  // when that Computer is the one paired to this machine.
  computerId?: string | null;
  disabled?: boolean;
  onInput: (value: string) => void;
}

// A folder path on a Computer. The text field keeps every browser and every
// other machine working; the desktop shell's native picker appears beside it
// only when the target Computer is this machine's paired one.
export default function FolderField(props: FolderFieldProps) {
  const [pairedId, setPairedId] = createSignal<string | null | undefined>(undefined);
  let read = 0;
  createEffect(
    () => props.computerId ?? null,
    (target) => {
      const current = ++read;
      setPairedId(undefined);
      if (target === null || target === "") return;
      void readLocalComputerId(target)
        .then((answer) => {
          if (current !== read) return;
          setPairedId(typeof answer === "string" && answer === target ? answer : null);
        })
        .catch(() => {
          if (current === read) setPairedId(null);
        });
    },
  );
  const canPick = () =>
    typeof spacePageBridge()?.pickLocalFolder === "function" &&
    typeof props.computerId === "string" &&
    props.computerId !== "" &&
    pairedId() === props.computerId;

  async function choose() {
    const pick = spacePageBridge()?.pickLocalFolder;
    if (!pick || props.disabled || !canPick()) return;
    try {
      const folder = await pick();
      if (typeof folder === "string" && folder !== "") props.onInput(folder);
    } catch {
      // A cancelled or failed picker leaves what the User typed in place.
    }
  }

  return (
    <div class="detail-row__form">
      <Input
        id={props.id}
        class="mono"
        name={props.name}
        type="text"
        ariaLabel={props.ariaLabel}
        placeholder={t("folder.placeholder")}
        value={props.value}
        disabled={props.disabled}
        onInput={(event) => props.onInput(event.currentTarget.value)}
      />
      <Show when={canPick()}>
        <Button variant="quiet" disabled={props.disabled} onClick={() => void choose()}>
          {t("folder.choose")}
        </Button>
      </Show>
    </div>
  );
}
