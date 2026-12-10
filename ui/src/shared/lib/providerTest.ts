import type { ProviderTestResult } from "@/shared/api";
import { t } from "@/shared/i18n";

// One line for a structured connection probe. The status owns the words; the
// Space's own message is the fallback for a status this build does not know.
export function providerTestMessage(result: ProviderTestResult): string {
  const latency = result.latency_ms ?? 0;
  switch (result.status) {
    case "ok":
      return result.model_count == null
        ? t("settings.providers.test.ok", { latency })
        : t("settings.providers.test.okModels", { latency, count: result.model_count });
    case "auth_failed":
      return t("settings.providers.test.auth", {
        status: String(result.http_status ?? 401),
      });
    case "missing_v1":
      return t("settings.providers.test.missingV1");
    case "not_found":
      return t("settings.providers.test.notFound");
    case "unreachable":
      return t("settings.providers.test.unreachable");
    case "server_error":
      return t("settings.providers.test.server");
    case "unsupported_listing":
      return t("settings.providers.test.unsupported");
    default:
      return result.message ?? t("settings.providers.test.failed");
  }
}
