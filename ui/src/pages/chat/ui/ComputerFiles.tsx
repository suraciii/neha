// One Chat's Files as the Screen's workbench lists them: download rows through
// the shared FileCard, ordered by name so a long Chat's files stay findable.
// A missing or empty index is an empty list, not an error.
import { createMemo, For, Show } from "solid-js";
import type { FileSummary } from "@/shared/api";
import { t } from "@/shared/i18n";
import FileCard from "@/shared/ui/FileCard";
import "./ComputerFiles.css";

export interface ComputerFileRow {
  id: string;
  file: FileSummary | null;
}

// The File rows the workbench shows, by name. A value the index lacks stays a
// row named by its id: FileCard already handles a missing summary.
export function computerFileRows(
  files: Record<string, FileSummary> | null | undefined,
): ComputerFileRow[] {
  if (!files) return [];
  return Object.entries(files)
    .filter(([id]) => id !== "")
    .map(([id, file]) => ({ id, file: file ?? null }))
    .sort((left, right) => {
      const a = left.file?.name ?? left.id;
      const b = right.file?.name ?? right.id;
      return a.localeCompare(b, undefined, { numeric: true, sensitivity: "base" });
    });
}

export default function ComputerFiles(props: { files?: Record<string, FileSummary> | null }) {
  const rows = createMemo(() => computerFileRows(props.files));
  return (
    <Show
      when={rows().length > 0}
      fallback={
        <p class="computer-files__empty" role="status">
          {t("screen.files.empty")}
        </p>
      }
    >
      <div class="computer-files">
        <For each={rows()}>{(row) => <FileCard id={row.id} file={row.file} />}</For>
      </div>
    </Show>
  );
}
