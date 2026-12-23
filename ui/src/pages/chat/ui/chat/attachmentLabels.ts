// Display only. Upload, removal and the button's accessible name use the File.
export interface AttachmentLabel {
  context: string;
  name: string;
  version: string;
  extension: string;
  longName: boolean;
}

// Estimate which part can give way on a two-column phone card. CSS handles
// the actual fit. Count wide names in cells and never cut a surrogate pair.
const WIDE =
  /[\u1100-\u115f\u2e80-\ua4cf\uac00-\ud7a3\uf900-\ufaff\ufe30-\ufe4f\uff00-\uff60\uffe0-\uffe6]/u;
function cells(text: string): number {
  let width = 0;
  for (const char of text) width += WIDE.test(char) ? 2 : 1;
  return width;
}

const VERSION = /[-_. ](v\d+(?:\.\d+)*)$/i;
function splitName(full: string) {
  // Don't mistake a decimal, a dotfile or the end of a range for metadata.
  const suffix = /\.[a-z0-9]{1,8}$/i.exec(full);
  const ext = suffix?.index && /[a-z]/i.test(suffix[0]) && !VERSION.test(full) ? suffix[0] : "";
  const stem = full.slice(0, full.length - ext.length);
  const match = VERSION.exec(stem);
  const version = match?.index && !VERSION.test(stem.slice(0, match.index)) ? match : null;
  return {
    main: version ? stem.slice(0, version.index) : stem,
    version: version?.[1] ?? "",
    extension: ext.slice(1),
  };
}

// Put the first differing word ahead of the shared context. Ignore siblings
// that differ only in version or type: those differences already have space
// of their own, and another sibling may also differ in language.
function sharedStart(main: string, siblings: readonly string[]): number {
  let best = main.length;
  for (const other of siblings) {
    if (main === other) continue;
    let end = 0;
    for (const char of main) {
      if (!other.startsWith(char, end)) break;
      end += char.length;
    }
    // For Chinese and English copies of several revisions, only the part
    // common to the whole series is expendable, not the language as well.
    if (end < best && cells(main.slice(0, end)) >= 4) best = end;
  }
  return best < main.length ? best : 0;
}

export function attachmentLabels(names: readonly string[]): AttachmentLabel[] {
  const parts = names.map(splitName);
  const siblings = parts.map((item) => item.main);
  return parts.map(({ main, version, extension }, index) => {
    const full = names[index] ?? main;
    if (cells(full) <= 12 && !version) {
      return { context: "", name: full, version: "", extension: "", longName: false };
    }
    let cut = sharedStart(main, siblings);
    // After removing the other copy, keep a lone document's useful ending.
    if (!cut && names.length === 1 && !VERSION.test(main)) {
      cut = /[^\s_·/\\—–－-]+$/.exec(main)?.index ?? 0;
    }
    const name = main.slice(cut);
    return { context: main.slice(0, cut), name, version, extension, longName: cells(name) > 8 };
  });
}
