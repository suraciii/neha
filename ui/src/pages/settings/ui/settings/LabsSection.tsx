// The dedicated Experimental features page: one page-level note, Personal and
// This Space groups (or one flat list in a personal Local Space), page-level
// read-error retry, and the device-local Desktop companion Lab.
import { createEffect, createMemo, Show } from "solid-js";
import type { LabFlagView } from "@/shared/api";
import { t } from "@/shared/i18n";
import { knownLabs, LAB_COPY, type LabCopyEntry, type LabsFlagsStatus } from "@/shared/lib/flags";
import Banner from "@/shared/ui/Banner";
import {
  type CompanionSettingsController,
  createCompanionSettingsController,
} from "./companionSettings";
import LabsGroup from "./LabsGroup";
import "./SettingsGroup.css";

export interface LabsSectionProps {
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
  companion?: CompanionSettingsController;
  /** The legacy /settings/space-labs address scrolls to This Space when present. */
  focusSpace?: boolean;
}

export default function LabsSection(props: LabsSectionProps) {
  const companion = props.companion ?? createCompanionSettingsController();
  const copyMap = () => props.copyMap ?? LAB_COPY;

  const companionSupported = createMemo(
    () => companion.desktop() && companion.settings()?.supported === true,
  );
  const companionEnabled = createMemo(
    () => companionSupported() && companion.settings()?.enabled === true,
  );
  const desktopCompanionLab = createMemo((): LabFlagView | null => {
    if (!companionSupported()) return null;
    const enabled = companionEnabled();
    return {
      key: "desktop_companion",
      scope: "user",
      enabled,
      base_enabled: false,
      override_enabled: enabled ? true : undefined,
      can_edit: true,
      locked_off: false,
      reason: enabled ? "labs_opt_in" : "default",
    };
  });

  const userLabs = createMemo(() => props.labs.filter((lab) => lab.scope === "user"));
  const spaceLabs = createMemo(() => props.labs.filter((lab) => lab.scope === "space"));
  const personalLabs = createMemo(() => {
    const local = desktopCompanionLab();
    return local ? [...userLabs(), local] : userLabs();
  });
  const flatLabs = createMemo(() => {
    const local = desktopCompanionLab();
    return local ? [...props.labs, local] : props.labs;
  });
  const visiblePersonalLabs = createMemo(() => knownLabs(personalLabs(), copyMap()));
  const visibleSpaceLabs = createMemo(() => knownLabs(spaceLabs(), copyMap()));
  const visibleFlatLabs = createMemo(() => knownLabs(flatLabs(), copyMap()));
  const hasVisibleRows = () =>
    props.soloLocal
      ? visibleFlatLabs().length > 0
      : visiblePersonalLabs().length > 0 || visibleSpaceLabs().length > 0;
  const showReadError = () =>
    props.status === "error" && (hasVisibleRows() || Object.keys(copyMap()).length > 0);

  function handleSetLab(key: string, enabled: boolean | null): Promise<boolean> {
    if (key === "desktop_companion") {
      return companion.save({ enabled: enabled === true }).then((result) => result.ok);
    }
    return props.onSetLab ? props.onSetLab(key, enabled) : Promise.resolve(false);
  }

  const onSetLab = () => (props.onSetLab || companionSupported() ? handleSetLab : undefined);

  // Both groups share the dialog's one armed confirmation; each only
  // recognizes a key from its own list so the other group's disarm effect
  // never clears a confirmation the first group just armed.
  const personalArmedDisable = () => {
    const armed = props.armedDisable;
    if (!armed) return undefined;
    return () => {
      const key = armed();
      return key !== null && personalLabs().some((lab) => lab.key === key) ? key : null;
    };
  };
  const spaceArmedDisable = () => {
    const armed = props.armedDisable;
    if (!armed) return undefined;
    return () => {
      const key = armed();
      return key !== null && spaceLabs().some((lab) => lab.key === key) ? key : null;
    };
  };

  let section: HTMLElement | undefined;
  let scrolledFor: string | null = null;
  createEffect(
    () => ({
      shown: props.shown,
      focusSpace: props.focusSpace === true && !props.soloLocal,
      ready: visibleSpaceLabs().length > 0,
    }),
    ({ shown, focusSpace, ready }) => {
      if (!shown || !focusSpace) {
        scrolledFor = null;
        return;
      }
      if (!ready || scrolledFor === "space") return;
      queueMicrotask(() => {
        if (!props.shown || props.soloLocal || scrolledFor === "space") return;
        const target = section?.querySelector<HTMLElement>('[data-labs-anchor="space"]');
        if (!target) return;
        target.scrollIntoView?.({ block: "start" });
        scrolledFor = "space";
      });
    },
  );

  return (
    <Show when={props.shown}>
      <section class="settings-section settings-section--labs" ref={section}>
        <h2 class="settings-section__title">{t("settings.section.labs")}</h2>
        <p class="panel__note">{t("settings.labs.page.note")}</p>

        <Show when={props.soloLocal}>
          <LabsGroup
            labs={flatLabs()}
            allLabs={props.labs}
            busy={props.busy}
            soloLocal={props.soloLocal}
            memberCount={props.memberCount}
            copyMap={copyMap()}
            armedDisable={props.armedDisable}
            setArmedDisable={props.setArmedDisable}
            onSetLab={onSetLab()}
          />
        </Show>

        <Show when={!props.soloLocal}>
          <Show when={visiblePersonalLabs().length > 0}>
            <LabsGroup
              title={t("settings.labs.personal.title")}
              note={t("settings.labs.personal.note")}
              labs={personalLabs()}
              allLabs={props.labs}
              busy={props.busy}
              soloLocal={props.soloLocal}
              memberCount={props.memberCount}
              copyMap={copyMap()}
              armedDisable={personalArmedDisable()}
              setArmedDisable={props.setArmedDisable}
              onSetLab={onSetLab()}
            />
          </Show>
          <Show when={visibleSpaceLabs().length > 0}>
            <LabsGroup
              title={t("settings.labs.space.title")}
              note={props.memberCount > 1 ? t("settings.labs.space.note") : undefined}
              labs={spaceLabs()}
              allLabs={props.labs}
              busy={props.busy}
              soloLocal={props.soloLocal}
              memberCount={props.memberCount}
              copyMap={copyMap()}
              armedDisable={spaceArmedDisable()}
              setArmedDisable={props.setArmedDisable}
              onSetLab={onSetLab()}
              groupAnchor="space"
            />
          </Show>
        </Show>

        <Show when={showReadError()}>
          <Banner
            tone="error"
            retryLabel={t("common.retry")}
            onRetry={props.onRetry ? () => void props.onRetry?.() : undefined}
          >
            {t("settings.labs.readError")}
          </Banner>
        </Show>
      </section>
    </Show>
  );
}
