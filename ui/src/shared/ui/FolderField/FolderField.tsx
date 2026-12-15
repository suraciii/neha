import { Show } from "solid-js";
import { spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import { Input } from "@/shared/ui/Field";

export interface FolderFieldProps {
  id?: string;
  name: string;
  ariaLabel: string;
  value: string;
  disabled?: boolean;
  onInput: (value: string) => void;
}

// A folder path on this computer. The text field keeps every browser working;
// the desktop shell's native picker appears beside it when that bridge is there
// and fills the field with the folder the User chose.
export default function FolderField(props: FolderFieldProps) {
  const canPick = () => typeof spacePageBridge()?.pickLocalFolder === "function";

  async function choose() {
    const pick = spacePageBridge()?.pickLocalFolder;
    if (!pick || props.disabled) return;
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
