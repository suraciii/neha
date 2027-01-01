// One Chat's Files as the Screen's workbench lists them: download rows through
// the shared FileCard, ordered by name so a long Chat's files stay findable.
// These are the Chat's own shared files, not the Computer's Workspace files,
// so the heading names them honestly. A missing or empty index is an empty
// list, not an error.
import { createMemo, For, Show } from "solid-js";
import { FileCard, type FileLightboxImage, isSafeRasterImage } from "@/entities/file";
import type { FileSummary } from "@/shared/api";
import { t } from "@/shared/i18n";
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
  const gallery = (): FileLightboxImage[] =>
    rows()
      .filter((row) => row.file !== null && isSafeRasterImage(row.file.media_type))
      .map((row) => ({ id: row.id, name: row.file?.name ?? row.id }));
  return (
    <div class="computer-files">
      <header class="computer-files__head">
        <h3 class="computer-files__title">{t("screen.workbench.files")}</h3>
        <p class="computer-files__hint">{t("screen.files.hint")}</p>
      </header>
      <Show
        when={rows().length > 0}
        fallback={
          <p class="computer-files__empty" role="status">
            {t("screen.files.empty")}
          </p>
        }
      >
        <div class="computer-files__list">
          <For each={rows()}>
            {(row) => <FileCard id={row.id} file={row.file} images={gallery()} />}
          </For>
        </div>
      </Show>
    </div>
  );
}
