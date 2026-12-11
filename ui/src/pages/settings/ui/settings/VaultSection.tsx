// The Vault section of Settings: a summary of what the User's Vault holds and
// the one way to the workspace that manages it. The workspace owns every read
// and write; this section only counts what the shell already read.

import { Show } from "solid-js";
import type { VaultEntry } from "@/shared/api";
import { t } from "@/shared/i18n";
import DetailRow from "@/shared/ui/DetailRow";
import Icon from "@/shared/ui/Icon";
import type { SettingsReadStatus } from "../../model/store";
import type { SectionProps } from "./SectionProps";

export default function VaultSection(
  props: SectionProps & {
    vault: VaultEntry[];
    status: SettingsReadStatus;
    busy: boolean;
    onRefresh: () => Promise<void>;
    onOpenVault: () => void;
  },
) {
  // A Space written before the listing answers no entries at all; the section
  // shows the empty summary instead of reading `.length` off nothing.
  const entries = () => props.vault ?? [];
  const attention = () => entries().filter((entry) => entry.readable === false).length;
  const showSummary = () => props.status === "ready" || entries().length > 0;

  return (
    <Show when={props.shown}>
      <section class="settings-section" data-settings-vault>
        <h2 class="settings-section__title">{t("settings.section.vault")}</h2>
        <p class="panel__note">{t("settings.vault.hint")}</p>

        <Show when={props.status === "error"}>
          <div class="panel__foot panel__foot--end">
            <p class="panel__note">{t("settings.read.error")}</p>
            <button
              class="btn btn--quiet"
              type="button"
              disabled={props.status === "loading"}
              onClick={() => void props.onRefresh()}
            >
              {t("common.retry")}
            </button>
          </div>
        </Show>
        <Show when={props.status === "idle" || props.status === "loading"}>
          <p class="rows__empty" role="status">
            {t("common.loading")}
          </p>
        </Show>

        <Show when={showSummary()}>
          <div class="panel">
            <div class="panel__body">
              <DetailRow label={t("settings.vault.summary.entries")}>
                <span>{entries().length}</span>
              </DetailRow>
              <DetailRow
                label={t("settings.vault.summary.attention")}
                note={t("settings.vault.summary.attention.note")}
              >
                <span class={attention() > 0 ? "settings-vault__warning" : undefined}>
                  <Show when={attention() > 0}>
                    <Icon name="alert" size="sm" />
                  </Show>
                  {attention()}
                </span>
              </DetailRow>
              <Show when={entries().length === 0}>
                <p class="panel__note">{t("settings.vault.summary.none")}</p>
                <p class="field__hint">{t("settings.vault.summary.none.text")}</p>
              </Show>
            </div>
            <div class="panel__foot panel__foot--end">
              <button
                class="btn btn--quiet"
                type="button"
                disabled={props.busy}
                onClick={props.onOpenVault}
              >
                <Icon name="lock" size="sm" />
                {t("settings.vault.open")}
              </button>
            </div>
          </div>
        </Show>
      </section>
    </Show>
  );
}
