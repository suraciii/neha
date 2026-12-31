// Places a dictated transcript into the draft at the caret. The insertion
// keeps every other draft part (attachments, mentions, reply target) intact,
// and reports where the inserted text landed so a polished result can be
// swapped back for the raw transcript.

export interface DictationInsertion {
  value: string;
  // Index where the inserted text begins in `value`.
  start: number;
  // Caret position after the inserted text in `value`.
  caret: number;
}

export function insertDictationText(
  draft: string,
  text: string,
  selectionStart?: number | null,
  selectionEnd?: number | null,
): DictationInsertion {
  if (text === "") {
    return { value: draft, start: draft.length, caret: draft.length };
  }
  // A draft nobody focused has no caret the reader chose; appending keeps all
  // existing text intact instead of guessing a position inside it.
  const start =
    selectionStart === null ||
    selectionStart === undefined ||
    !Number.isFinite(selectionStart) ||
    selectionStart < 0 ||
    selectionStart > draft.length
      ? draft.length
      : Math.floor(selectionStart);
  const rawEnd =
    selectionEnd === null ||
    selectionEnd === undefined ||
    !Number.isFinite(selectionEnd) ||
    selectionEnd < start
      ? start
      : Math.min(Math.floor(selectionEnd), draft.length);
  const value = `${draft.slice(0, start)}${text}${draft.slice(rawEnd)}`;
  return { value, start, caret: start + text.length };
}

export interface DictationRestoreSlice {
  start: number;
  end: number;
  inserted: string;
  rawText: string;
}

/**
 * Replaces a previously inserted polished dictation span back with its raw
 * transcript if the surrounding draft still contains the exact inserted slice.
 */
export function applyDictationRestore(
  draft: string,
  info: DictationRestoreSlice,
): { value: string; caret: number } | null {
  if (draft.slice(info.start, info.end) !== info.inserted) return null;
  const value = `${draft.slice(0, info.start)}${info.rawText}${draft.slice(info.end)}`;
  return { value, caret: info.start + info.rawText.length };
}
