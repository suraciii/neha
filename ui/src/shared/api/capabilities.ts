// What the Space's own bootstrap says it can do for this client. The page
// boot records the answer once per Space, and the surfaces that offer a File
// preview read it, so a Space without a document engine never offers an
// Office preview that must fail.
import { createSignal } from "solid-js";
import type { SpaceBootstrap, WebhookReachability } from "@/generated/space";

export type { WebhookReachability } from "@/generated/space";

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

/** Where an external service can reach this Space's Webhook ingress. */
export interface WebhookCapability {
  reachability: WebhookReachability;
  /** The external origin a Webhook URL is built on, without a trailing slash. */
  baseOrigin: string | null;
}

/**
 * Reads what the Space's bootstrap says about Webhook reachability. A Space
 * built before the capability existed omits it, and any mode without a usable
 * external origin is read as `local_only` so the client never shows a URL that
 * cannot receive requests.
 */
export function spaceWebhookCapability(
  bootstrap: SpaceBootstrap | null | undefined,
): WebhookCapability {
  const reachability = bootstrap?.webhook_reachability;
  if (reachability !== "public" && reachability !== "relay") {
    return { reachability: "local_only", baseOrigin: null };
  }
  const raw = bootstrap?.webhook_base_origin;
  const baseOrigin = typeof raw === "string" ? raw.trim().replace(/\/+$/, "") : "";
  if (baseOrigin === "") {
    return { reachability: "local_only", baseOrigin: null };
  }
  return { reachability, baseOrigin };
}

// Fail closed until the Space's bootstrap says an external service can reach
// the Webhook ingress.
const [webhookReachabilitySignal, setWebhookReachability] =
  createSignal<WebhookReachability>("local_only");
const [webhookBaseOriginSignal, setWebhookBaseOrigin] = createSignal<string | null>(null);

// Whether an external service can reach this Space's Webhook ingress.
export function webhookReachability(): WebhookReachability {
  return webhookReachabilitySignal();
}

// The origin a Webhook URL is built on, when the Space has one.
export function webhookBaseOrigin(): string | null {
  return webhookBaseOriginSignal();
}

/** The capability pair the Automations page reads to render a Webhook setup. */
export function webhookCapability(): WebhookCapability {
  return { reachability: webhookReachabilitySignal(), baseOrigin: webhookBaseOriginSignal() };
}

/**
 * Records what the Space's bootstrap says it can do. The page boot calls it
 * with the bootstrap it read, or null when the Space has none, which keeps
 * the defaults.
 */
export function applySpaceBootstrap(bootstrap: SpaceBootstrap | null | undefined): void {
  setDocumentPreview(spaceAllowsDocumentPreview(bootstrap));
  const webhook = spaceWebhookCapability(bootstrap);
  setWebhookReachability(webhook.reachability);
  setWebhookBaseOrigin(webhook.baseOrigin);
}
