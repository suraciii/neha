// A Computer's runtime preferences: the Hosted screen size and a Local or SSH
// Computer's execution policy. The policy starts folded to the value the Space
// confirmed; opening it shows every choice's consequence and the scope the
// choice covers, so a reader decides before pressing a radio.
import { createSignal, For, onCleanup, Show } from "solid-js";
import {
  type Computer,
  computerOffersScreen,
  type LocalExecutionPolicy,
  type ScreenGeometry,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import Disclosure from "@/shared/ui/Disclosure";
import Icon from "@/shared/ui/Icon";
import Radio from "@/shared/ui/Radio";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import {
  POLICY_CHOICES,
  policyLabelOf,
  policyOrderFor,
  recordedExecutionPolicy,
} from "./presentation";
import type { ComputersSectionProps, RuntimeDetailState } from "./types";

interface ComputerPolicySectionProps {
  computer: Computer;
  /** The Computer's disambiguated name, for the scope sentence. */
  computerName?: string;
  busy: boolean;
  runtime: RuntimeDetailState;
  onSetExecutionPolicy: ComputersSectionProps["onSetExecutionPolicy"];
  onNote: ComputersSectionProps["onNote"];
}

// The owner's execution policy: one row that states the confirmed value, and
// the choice list behind it. A press writes at once; there is no Done button.
export function ComputerPolicySection(props: ComputerPolicySectionProps) {
  const { policyDraft, setPolicyDraft, policyError, setPolicyError } = props.runtime;
  // Read the parent's Computer through an accessor so the fold follows a
  // refreshed record instead of pinning the first object it rendered with.
  const computer = () => props.computer;
  const [open, setOpen] = createSignal(false);
  const [saving, setSaving] = createSignal(false);
  let alive = true;
  onCleanup(() => {
    alive = false;
  });
  // A list refresh can replace the record while the row is open. Keep the
  // typed choice until its write settles, so the checked value does not jump
  // back to the old one mid-write.
  const policyOf = (computer: Computer): LocalExecutionPolicy => {
    const draft = policyDraft();
    if (draft !== null && draft.computer === computer.id) return draft.policy;
    return recordedExecutionPolicy(computer);
  };
  const writing = (computer: Computer): boolean => {
    const draft = policyDraft();
    return saving() || (draft !== null && draft.computer === computer.id);
  };

  async function chooseExecutionPolicy(
    computer: Computer,
    policy: LocalExecutionPolicy,
  ): Promise<void> {
    if (
      props.busy ||
      writing(computer) ||
      !policyOrderFor(computer).includes(policy) ||
      policyOf(computer) === policy
    ) {
      return;
    }
    const targetId = computer.id;
    props.onNote(null);
    setPolicyError(null);
    setSaving(true);
    setPolicyDraft({ computer: targetId, policy });
    let saved = false;
    try {
      saved = await props.onSetExecutionPolicy(computer, policy);
    } catch {
      saved = false;
    } finally {
      setSaving(false);
      // A refused or rejected write returns the control to the recorded value
      // so the radio list never stays stuck disabled.
      setPolicyDraft((current) => (current?.computer === targetId ? null : current));
    }
    if (!alive || props.computer.id !== targetId) return;
    if (saved) {
      props.onNote("settings.computers.policy.saved");
      return;
    }
    setPolicyError(t("settings.computers.policy.error"));
  }

  return (
    <Show when={computer().kind === "local" || computer().kind === "ssh"}>
      {/* The page's two folds share one trigger shape: icon, label, value,
          then the shared chevron. The Preferences `settings-fold` row spreads
          its blocks apart, so this fold keeps its own summary class. */}
      <Disclosure
        class="computer-fold computer-policy"
        open={open()}
        onToggle={setOpen}
        summary={
          <>
            <span class="computer-fold__icon">
              <Icon name="shield" size="sm" />
            </span>
            <span class="computer-fold__label">{t("settings.computers.policy.title")}</span>
            <span class="computer-fold__value">{policyLabelOf(computer())}</span>
          </>
        }
      >
        <Show when={open()}>
          <div class="computer-policy__body">
            <p class="computer-policy__hint">
              {t("settings.computers.policy.applies", {
                computer: props.computerName ?? computer().name,
              })}
            </p>
            <div class="rows" role="radiogroup" aria-label={t("settings.computers.policy.title")}>
              <For each={policyOrderFor(computer())}>
                {(policy) => (
                  <Radio
                    class="row settings-choice"
                    name={`computer_execution_policy_${computer().id}`}
                    value={policy}
                    checked={policyOf(computer()) === policy}
                    disabled={props.busy || writing(computer())}
                    onChange={() => void chooseExecutionPolicy(computer(), policy)}
                  >
                    <span class="settings-choice__icon">
                      <Icon name={POLICY_CHOICES[policy].icon} size="sm" />
                    </span>
                    <span class="row__text">
                      <span class="row__name">{t(POLICY_CHOICES[policy].label)}</span>
                      <span class="row__meta">{t(POLICY_CHOICES[policy].hint)}</span>
                    </span>
                  </Radio>
                )}
              </For>
            </div>
            <Show when={policyError()}>
              {(message) => (
                <p class="computer-policy__error" role="alert">
                  {message()}
                </p>
              )}
            </Show>
          </div>
        </Show>
      </Disclosure>
    </Show>
  );
}

interface ComputerScreenSectionProps {
  computer: Computer;
  busy: boolean;
  runtime: RuntimeDetailState;
  onSetScreenGeometry: ComputersSectionProps["onSetScreenGeometry"];
  onNote: ComputersSectionProps["onNote"];
}

// The resolution every Bot desktop on a Hosted Computer runs at.
export function ComputerScreenSection(props: ComputerScreenSectionProps) {
  const { screenGeometryDraft, setScreenGeometryDraft } = props.runtime;
  // Read the parent's Computer through an accessor so the detail follows a
  // refreshed record instead of pinning the first object it was rendered with.
  const computer = () => props.computer;
  const [saving, setSaving] = createSignal(false);
  let alive = true;
  onCleanup(() => {
    alive = false;
  });
  const geometryOf = (computer: Computer): ScreenGeometry => {
    const draft = screenGeometryDraft();
    if (draft !== null && draft.computer === computer.id) return draft.geometry;
    return computer.screen_geometry ?? "standard";
  };

  async function chooseScreenGeometry(computer: Computer, geometry: ScreenGeometry): Promise<void> {
    // The Space applies the resolution to a running desktop, so an offline
    // Computer refuses it; the control stays disabled until it is awake.
    if (props.busy || saving() || !computer.online || geometryOf(computer) === geometry) return;
    const targetId = computer.id;
    props.onNote(null);
    setSaving(true);
    setScreenGeometryDraft({ computer: targetId, geometry });
    try {
      if (await props.onSetScreenGeometry(computer, geometry)) {
        if (alive && props.computer.id === targetId) {
          props.onNote("settings.computers.screen.saved");
        }
      }
    } catch {
      // Refusal state is owned by the dialog banner; never leave the draft stuck.
    } finally {
      setSaving(false);
      setScreenGeometryDraft((current) => (current?.computer === targetId ? null : current));
    }
  }

  return (
    <Show when={computerOffersScreen(computer())}>
      <div class="computer-screen">
        <h3 class="computer-section__title" id="computer-screen-title">
          {t("settings.computers.screen.title")}
        </h3>
        <p class="computer-policy__hint">{t("settings.computers.screen.hint")}</p>
        <Show when={!computer().online}>
          <p class="computer-policy__hint">{t("settings.computers.screen.offline")}</p>
        </Show>
        <SegmentedControl<ScreenGeometry>
          label={t("settings.computers.screen.title")}
          value={geometryOf(computer())}
          disabled={props.busy || saving() || !computer().online}
          items={[
            {
              value: "standard",
              label: t("settings.computers.screen.standard"),
            },
            {
              value: "hd",
              label: t("settings.computers.screen.hd"),
            },
          ]}
          onChange={(geometry) => void chooseScreenGeometry(computer(), geometry)}
        />
      </div>
    </Show>
  );
}

// The standalone runtime block: a Hosted Computer's screen size plus, on a
// Local or SSH Computer, the execution policy fold. The detail page composes
// the named sections into their own groups.
export default function ComputerRuntimeSection(
  props: ComputerPolicySectionProps & {
    onSetScreenGeometry: ComputersSectionProps["onSetScreenGeometry"];
  },
) {
  return (
    <>
      <ComputerScreenSection
        computer={props.computer}
        busy={props.busy}
        runtime={props.runtime}
        onSetScreenGeometry={props.onSetScreenGeometry}
        onNote={props.onNote}
      />
      <ComputerPolicySection
        computer={props.computer}
        computerName={props.computerName}
        busy={props.busy}
        runtime={props.runtime}
        onSetExecutionPolicy={props.onSetExecutionPolicy}
        onNote={props.onNote}
      />
    </>
  );
}
