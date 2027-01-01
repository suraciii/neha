import { createSignal } from "solid-js";

// Allowed until the Space's bootstrap says otherwise: a Space that predates
// the field never says so.
const [documentPreview, setDocumentPreview] = createSignal(true);

// Whether this Space converts Office documents for the in-app preview.
export function documentPreviewEnabled(): boolean {
  return documentPreview();
}

// Records the bootstrap capability once per Space.
export function setDocumentPreviewEnabled(enabled: boolean): void {
  setDocumentPreview(enabled);
}
