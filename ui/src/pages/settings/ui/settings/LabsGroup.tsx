// Renders a list of known experimental features (Labs) with per-row switches,
// prerequisite hints, locked-off explanations, multi-member Space disable
// confirmation, anti-tombstone persistence, and read-only status for non-admin
// Members. Hidden completely when no known experimental features exist.
import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type { LabFlagView } from "@/shared/api";
import { t } from "@/shared/i18n";
import { knownLabs, LAB_COPY, type LabCopyEntry, type LabsFlagsStatus } from "@/shared/lib/flags";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import SwitchRow from "@/shared/ui/SwitchRow";
import "./SettingsGroup.css";

export type { LabsFlagsStatus };

export interface LabsGroupProps {
  /** Group heading; omitted inside a dedicated section that already owns the page title. */
  title?: string;
  note?: string;
  labs: readonly LabFlagView[];
  /** Full Lab list for cross-scope prerequisite lookups; defaults to this group's labs. */
  allLabs?: readonly LabFlagView[];
  busy: boolean;
  soloLocal: boolean;
  memberCount: number;
  /** Optional copy map override; defaults to production `LAB_COPY`. */
  copyMap?: Readonly<Record<string, LabCopyEntry>>;
  /** Optional dialog-owned confirmation state so section switches disarm pending confirmations. */
  armedDisable?: () => string | null;
  setArmedDisable?: (key: string | null) => void;
  onSetLab?: (key: string, enabled: boolean | null) => Promise<boolean>;
  /** Identifies a group for the legacy Space-Labs deep-link scroll. */
  groupAnchor?: string;
}

export default function LabsGroup(props: LabsGroupProps) {
  const [localArmed, setLocalArmed] = createSignal<string | null>(null);
  const [pendingKeys, setPendingKeys] = createSignal<ReadonlySet<string>>(new Set());
  const [failedKeys, setFailedKeys] = createSignal<ReadonlySet<string>>(new Set());
  let group: HTMLDivElement | undefined;
  let confirmFocused = false;

  const armedDisable = () => (props.armedDisable ? props.armedDisable() : localArmed());
  const setArmedDisable = (key: string | null) => {
    if (props.setArmedDisable) props.setArmedDisable(key);
    else setLocalArmed(key);
  };

  const copyMap = () => props.copyMap ?? LAB_COPY;
  const visible = createMemo(() => knownLabs(props.labs, copyMap()));
  // Key `<For>` by stable string key so updating one Lab's state keeps its
  // SwitchRow and Switch DOM nodes mounted in place without focus loss.
  const visibleKeys = createMemo(() => visible().map((entry) => entry.lab.key));
  const entryFor = (key: string) => visible().find((entry) => entry.lab.key === key);
  const hasReadOnly = () => visible().some(({ lab }) => !lab.can_edit);

  function prerequisiteOf(copy: LabCopyEntry): { title: string; active: boolean } | null {
    const requires = copy.requires;
    if (requires === undefined) return null;
    const requiredCopy = copyMap()[requires];
    if (requiredCopy === undefined) return null;
    const active = (props.allLabs ?? props.labs).some((lab) => lab.key === requires && lab.enabled);
    return { title: t(requiredCopy.title), active };
  }

  // Disarm confirmation if the armed Lab stops being editable or turns off
  // remotely, returning focus from the confirmation bar to the switch (or the
  // read-only pane when the switch is gone).
  createEffect(
    () => {
      const key = armedDisable();
      if (key === null) return null;
      const entry = entryFor(key)?.lab;
      return !entry || !entry.can_edit || !entry.enabled || entry.locked_off ? key : null;
    },
    (disarmKey) => {
      if (disarmKey === null) return;
      const active = document.activeElement;
      const focusInConfirm =
        confirmFocused ||
        Boolean(active instanceof Element && active.closest(".inline-confirm") !== null);
      confirmFocused = false;
      setArmedDisable(null);
      if (!focusInConfirm) return;
      queueMicrotask(() => {
        const input = switchInput(disarmKey);
        if (input && !input.disabled) {
          input.focus();
          return;
        }
        group?.closest<HTMLElement>(".settings__pane")?.focus();
      });
    },
  );

  function handleFocusIn(event: FocusEvent) {
    const target = event.target;
    confirmFocused = target instanceof Element && target.closest(".inline-confirm") !== null;
  }

  function handleFocusOut(event: FocusEvent) {
    const next = event.relatedTarget;
    if (!(next instanceof Element && next.closest(".inline-confirm") !== null)) {
      confirmFocused = false;
    }
  }

  function switchInput(key: string): HTMLInputElement | null {
    return group?.querySelector<HTMLInputElement>(`input[name="lab_${key}"]`) ?? null;
  }

  function setPending(key: string, active: boolean) {
    setPendingKeys((current) => {
      const next = new Set(current);
      if (active) next.add(key);
      else next.delete(key);
      return next;
    });
  }

  function setFailed(key: string, failed: boolean) {
    setFailedKeys((current) => {
      const next = new Set(current);
      if (failed) next.add(key);
      else next.delete(key);
      return next;
    });
  }

  async function commit(lab: LabFlagView, target: boolean | null): Promise<boolean> {
    if (!props.onSetLab || pendingKeys().has(lab.key)) return false;
    setPending(lab.key, true);
    setFailed(lab.key, false);
    try {
      const ok = await props.onSetLab(lab.key, target);
      if (!ok) {
        const input = switchInput(lab.key);
        if (input) input.checked = entryFor(lab.key)?.lab.enabled ?? lab.enabled;
        setFailed(lab.key, true);
      }
      return ok;
    } finally {
      setPending(lab.key, false);
    }
  }

  function disableValue(lab: LabFlagView): boolean | null {
    // Anti-tombstone rule: turning off a default-off Lab deletes its override
    // row (`null`) rather than writing a `false` tombstone that would block
    // future default-on promotion. Default-on Labs write an explicit `false`.
    return lab.base_enabled ? false : null;
  }

  function askBeforeDisablingSpace(key: string) {
    const input = switchInput(key);
    if (input) input.checked = true;
    setArmedDisable(key);
  }

  function handleToggle(lab: LabFlagView, next: boolean) {
    // Keep the native checkbox pinned to the committed server state until the
    // save (or confirmation) succeeds so Solid never sees an uncommitted flip.
    const input = switchInput(lab.key);
    if (input) input.checked = lab.enabled;
    if (!lab.can_edit || lab.locked_off || props.busy || pendingKeys().has(lab.key)) return;
    const copy = entryFor(lab.key)?.copy;
    const prerequisite = copy ? prerequisiteOf(copy) : null;
    if (!next && lab.enabled) {
      // Disabling a Space-scoped Lab in a multi-member Space impacts every Member.
      if (lab.scope === "space" && props.memberCount > 1) {
        askBeforeDisablingSpace(lab.key);
        return;
      }
      void commit(lab, disableValue(lab));
      return;
    }
    if (next) {
      if (prerequisite && !prerequisite.active) return;
      if (armedDisable() === lab.key) setArmedDisable(null);
      void commit(lab, true);
      return;
    }
    void commit(lab, disableValue(lab));
  }

  function rowNote(lab: LabFlagView, copy: LabCopyEntry): string {
    const description = t(copy.description);
    if (lab.locked_off) {
      const lockedNote = props.soloLocal
        ? t("settings.labs.lockedOff.local")
        : t("settings.labs.lockedOff.deployment");
      return `${description} ${lockedNote}`;
    }
    const prerequisite = prerequisiteOf(copy);
    if (prerequisite && !prerequisite.active) {
      const key = lab.enabled
        ? "settings.labs.requires.inactive"
        : "settings.labs.requires.enableFirst";
      return `${description} ${t(key, { feature: prerequisite.title })}`;
    }
    return description;
  }

  function showReset(lab: LabFlagView): boolean {
    if (!lab.can_edit || lab.locked_off) return false;
    if (lab.override_enabled === null || lab.override_enabled === undefined) return false;
    // Default-off Labs already clear their override when switched off; show a
    // quiet Reset control when a default-on Lab was overridden or an explicit
    // `false` tombstone exists.
    return lab.base_enabled || lab.override_enabled === false;
  }

  return (
    <Show when={visibleKeys().length > 0}>
      <div
        class="settings-group settings-policies"
        ref={group}
        data-labs-anchor={props.groupAnchor}
        onFocusIn={handleFocusIn}
        onFocusOut={handleFocusOut}
      >
        <Show when={props.title}>
          {(title) => <h3 class="settings-group__title">{title()}</h3>}
        </Show>
        <Show when={props.note}>{(note) => <p class="settings-group__note">{note()}</p>}</Show>
        <div class="rows">
          <For each={visibleKeys()}>
            {(key) => {
              const entry = () => entryFor(key);
              const isPending = () => pendingKeys().has(key);
              const isFailed = () => failedKeys().has(key);
              const isArmed = () => armedDisable() === key;
              return (
                <Show when={entry()}>
                  {(resolved) => {
                    const lab = () => resolved().lab;
                    const copy = () => resolved().copy;
                    const needsSpaceConfirm = () =>
                      lab().scope === "space" && props.memberCount > 1;
                    const prerequisite = () => prerequisiteOf(copy());
                    const blockedByPrerequisite = () =>
                      prerequisite() !== null && !prerequisite()?.active && !lab().enabled;
                    return (
                      <SwitchRow
                        label={t(copy().title)}
                        note={rowNote(lab(), copy())}
                        name={`lab_${key}`}
                        checked={lab().locked_off ? false : lab().enabled}
                        status={
                          !lab().locked_off && lab().enabled
                            ? t("settings.general.state.on")
                            : t("settings.general.state.off")
                        }
                        plainStatus
                        disabled={
                          props.busy || isPending() || lab().locked_off || blockedByPrerequisite()
                        }
                        onChange={
                          lab().can_edit && props.onSetLab
                            ? (checked) => handleToggle(lab(), checked)
                            : undefined
                        }
                      >
                        <Show
                          when={needsSpaceConfirm() && lab().can_edit && Boolean(props.onSetLab)}
                        >
                          <InlineConfirm
                            armed={isArmed()}
                            label={t("settings.labs.disableSpace.confirm")}
                            confirmLabel={t("settings.labs.disableSpace.confirm")}
                            hint={t("settings.labs.disableSpace.hint")}
                            tone="neutral"
                            hiddenTrigger
                            disabled={props.busy || isPending()}
                            working={isPending()}
                            onArm={() => askBeforeDisablingSpace(key)}
                            onCancel={() => setArmedDisable(null)}
                            onConfirm={async () => {
                              if (await commit(lab(), disableValue(lab()))) {
                                setArmedDisable(null);
                              }
                            }}
                            fallback={() => switchInput(key)}
                          />
                        </Show>
                        <Show when={showReset(lab()) && !isArmed() && Boolean(props.onSetLab)}>
                          <div class="settings-labs__actions">
                            <Button
                              variant="quiet"
                              size="sm"
                              disabled={props.busy || isPending()}
                              onClick={() => void commit(lab(), null)}
                            >
                              {t("settings.labs.reset")}
                            </Button>
                          </div>
                        </Show>
                        <Show when={isFailed()}>
                          <Banner tone="error">{t("settings.labs.saveError")}</Banner>
                        </Show>
                      </SwitchRow>
                    );
                  }}
                </Show>
              );
            }}
          </For>
        </div>
        <Show when={hasReadOnly()}>
          <p class="panel__note">{t("settings.general.readOnly")}</p>
        </Show>
      </div>
    </Show>
  );
}
