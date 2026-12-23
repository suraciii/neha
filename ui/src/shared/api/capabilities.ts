// What the Space's own bootstrap says it can do for this client. The page
// boot records the answer once per Space, and the surfaces that offer a File
// preview read it, so a Space without a document engine never offers an
// Office preview that must fail.
import { createSignal } from "solid-js";
import type { SpaceBootstrap } from "@/generated/space";

// The bootstrap's `document_preview` field, read through an intersection so
// the client also compiles against a bootstrap type generated before the
// field existed.
type BootstrapWithDocumentPreview = SpaceBootstrap & { document_preview?: boolean };

/**
 * Whether the Space converts Office documents to PDF for the in-app preview.
 * Only a Space without a conversion engine, such as a Hosted one, answers
 * `false`; a Space built before the field existed omits it and is read as
 * allowing the preview, so an older Space keeps its document reader.
 */
export function spaceAllowsDocumentPreview(bootstrap: SpaceBootstrap | null | undefined): boolean {
  return (bootstrap as BootstrapWithDocumentPreview | null | undefined)?.document_preview !== false;
}

// Allowed until the Space's bootstrap says otherwise: a Space that predates
// the field never says so.
const [documentPreview, setDocumentPreview] = createSignal(true);

// Whether this Space converts Office documents for the in-app preview.
export function documentPreviewEnabled(): boolean {
  return documentPreview();
}

/**
 * Records what the Space's bootstrap says it can do. The page boot calls it
 * with the bootstrap it read, or null when the Space has none, which keeps
 * the defaults.
 */
export function applySpaceBootstrap(bootstrap: SpaceBootstrap | null | undefined): void {
  setDocumentPreview(spaceAllowsDocumentPreview(bootstrap));
}
