// What an `action` Card names: one navigation target, a short label, and an
// optional description. The click only navigates or opens a dialog; nothing
// here performs or submits a write.

import type { Card } from "@/shared/api";
import { type ActionTarget, parseActionTarget } from "@/shared/lib/actionTarget";

export const ACTION_CARD_KIND = "action";

const MAX_LABEL_LENGTH = 40;
const MAX_DESCRIPTION_LENGTH = 100;
// biome-ignore lint/suspicious/noControlCharactersInRegex: finding them is this expression's purpose.
const CONTROL = /[\u0000-\u001F\u007F-\u009F]/;

export interface ActionCardReference {
  target: ActionTarget;
  label: string;
  description?: string;
}

function isBareCard(card: Card): boolean {
  return (
    card.file == null &&
    card.result == null &&
    card.csp == null &&
    card.server == null &&
    card.question == null &&
    card.task == null &&
    (card.permissions == null || card.permissions.length === 0)
  );
}

// The action a well-formed Card names, or null when the Card, its label, its
// description, or its target falls outside the record's strict action input
// validation.
export function actionCardReference(card: Card): ActionCardReference | null {
  if (card.kind !== ACTION_CARD_KIND) return null;
  if (!isBareCard(card)) return null;
  const input = card.input;
  if (input === null || typeof input !== "object" || Array.isArray(input)) return null;
  const value = input as Record<string, unknown>;
  const keys = Object.keys(value);
  if (keys.some((key) => key !== "target" && key !== "label" && key !== "description")) {
    return null;
  }
  if (!("target" in value) || !("label" in value)) return null;
  const target = parseActionTarget(value.target);
  if (target === null) return null;
  if (typeof value.label !== "string" || CONTROL.test(value.label)) return null;
  const label = value.label.trim();
  if (label === "" || Array.from(label).length > MAX_LABEL_LENGTH) return null;
  let description: string | undefined;
  if (value.description !== undefined) {
    if (typeof value.description !== "string" || CONTROL.test(value.description)) return null;
    const trimmed = value.description.trim();
    if (Array.from(trimmed).length > MAX_DESCRIPTION_LENGTH) return null;
    if (trimmed !== "") description = trimmed;
  }
  return {
    target,
    label,
    ...(description === undefined ? {} : { description }),
  };
}
