// Dedicated Space Settings pane for Space-scoped experimental features.
// Admins toggle them (with multi-member confirmation when turning off);
// regular Members see read-only status badges.
import { Show } from "solid-js";
import type { LabFlagView } from "@/shared/api";
import { t } from "@/shared/i18n";
import type { LabCopyEntry } from "@/shared/lib/flags";
import LabsGroup, { type LabsFlagsStatus } from "./LabsGroup";

export default function SpaceLabsSection(props: {
  shown: boolean;
  labs: readonly LabFlagView[];
  status: LabsFlagsStatus;
  busy: boolean;
  soloLocal: boolean;
  memberCount: number;
  copyMap?: Readonly<Record<string, LabCopyEntry>>;
  armedDisable?: () => string | null;
  setArmedDisable?: (key: string | null) => void;
  onSetLab?: (key: string, enabled: boolean | null) => Promise<boolean>;
  onRetry?: () => Promise<void>;
}) {
  const spaceLabs = () => props.labs.filter((lab) => lab.scope === "space");
  const note = () =>
    props.memberCount > 1 ? t("settings.labs.space.note") : t("settings.labs.space.singleNote");

  return (
    <Show when={props.shown}>
      <section class="settings-section">
        <h2 class="settings-section__title">{t("settings.section.space-labs")}</h2>
        <LabsGroup
          note={note()}
          labs={spaceLabs()}
          status={props.status}
          busy={props.busy}
          soloLocal={props.soloLocal}
          memberCount={props.memberCount}
          copyMap={props.copyMap}
          armedDisable={props.armedDisable}
          setArmedDisable={props.setArmedDisable}
          onSetLab={props.onSetLab}
          onRetry={props.onRetry}
        />
      </section>
    </Show>
  );
}
