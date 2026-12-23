// What a Model is for, as the Models page groups it. A Provider may offer chat
// Models and speech Models side by side; the wire's `speech` field is the one
// authoritative answer, and a Model that names no speech use is a chat Model.
import type { Model } from "@/shared/api";
import { t } from "@/shared/i18n";

export type ModelSpeech = NonNullable<Model["speech"]>;
export type ModelRole = "chat" | ModelSpeech;

export function modelRole(model: Model): ModelRole {
  return model.speech ?? "chat";
}

export function modelRoleLabel(role: ModelRole): string {
  switch (role) {
    case "transcribe":
      return t("settings.providers.role.transcribe");
    case "synthesize":
      return t("settings.providers.role.synthesize");
    default:
      return t("settings.providers.role.chat");
  }
}

// The order the page reads them in: the everyday chat Models first, then the
// voices dictation and read-aloud use.
export const MODEL_ROLES: readonly ModelRole[] = ["chat", "transcribe", "synthesize"];
