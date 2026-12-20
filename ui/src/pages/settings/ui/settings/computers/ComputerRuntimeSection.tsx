// A Computer's runtime preferences: the Hosted screen size and a Local
// Computer's execution policy, each showing its choice while a write is in
// flight and falling back to the confirmed record on refusal.
import { For, Show } from "solid-js";
import {
  type Computer,
  computerOffersScreen,
  type LocalExecutionPolicy,
  type ScreenGeometry,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import Radio from "@/shared/ui/Radio";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import { POLICY_CHOICES, policyOrderFor, recordedExecutionPolicy } from "./presentation";
import type { ComputersSectionProps, RuntimeDetailState } from "./types";

interface ComputerRuntimeSectionProps {
  computer: Computer;
  busy: boolean;
  runtime: RuntimeDetailState;
  onSetScreenGeometry: ComputersSectionProps["onSetScreenGeometry"];
  onSetExecutionPolicy: ComputersSectionProps["onSetExecutionPolicy"];
  onNote: ComputersSectionProps["onNote"];
}

export default function ComputerRuntimeSection(props: ComputerRuntimeSectionProps) {
  const { policyDraft, setPolicyDraft, screenGeometryDraft, setScreenGeometryDraft } =
    props.runtime;
  // Read the parent's Computer through an accessor so the detail follows a
  // refreshed record instead of pinning the first object it was rendered with.
  const computer = () => props.computer;

  function screenGeometryOf(computer: Computer): ScreenGeometry {
    const draft = screenGeometryDraft();
    if (draft !== null && draft.computer === computer.id) return draft.geometry;
    return computer.screen_geometry ?? "standard";
  }

  async function chooseScreenGeometry(computer: Computer, geometry: ScreenGeometry): Promise<void> {
    // The Space applies the resolution to a running desktop, so an offline
    // Computer refuses it; the control stays disabled until it is awake.
    if (props.busy || !computer.online || screenGeometryOf(computer) === geometry) return;
    props.onNote(null);
    setScreenGeometryDraft({ computer: computer.id, geometry });
    if (await props.onSetScreenGeometry(computer, geometry)) {
      setScreenGeometryDraft(null);
      props.onNote("settings.computers.screen.saved");
      return;
    }
    setScreenGeometryDraft(null);
  }

  function renderScreenGeometry() {
    return (
      <Show when={computerOffersScreen(computer())}>
        <div class="computer-policy">
          <h3 class="computer-bots__title">{t("settings.computers.screen.title")}</h3>
          <p class="computer-policy__hint">{t("settings.computers.screen.hint")}</p>
          <Show when={!computer().online}>
            <p class="computer-policy__hint">{t("settings.computers.screen.offline")}</p>
          </Show>
          <SegmentedControl<ScreenGeometry>
            label={t("settings.computers.screen.title")}
            value={screenGeometryOf(computer())}
            disabled={props.busy || !computer().online}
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

  // The owner's explicit choice, or the server's default while none was made.
  function executionPolicyOf(computer: Computer): LocalExecutionPolicy {
    const draft = policyDraft();
    if (draft !== null && draft.computer === computer.id) return draft.policy;
    return recordedExecutionPolicy(computer);
  }

  async function chooseExecutionPolicy(
    computer: Computer,
    policy: LocalExecutionPolicy,
  ): Promise<void> {
    if (
      props.busy ||
      !policyOrderFor(computer).includes(policy) ||
      executionPolicyOf(computer) === policy
    ) {
      return;
    }
    props.onNote(null);
    setPolicyDraft({ computer: computer.id, policy });
    if (await props.onSetExecutionPolicy(computer, policy)) {
      // The refreshed record is the confirmed value; dropping the draft lets
      // the next read speak for itself.
      setPolicyDraft(null);
      props.onNote("settings.computers.policy.saved");
      return;
    }
    // A refused write keeps the control on the value the Space confirmed.
    setPolicyDraft(null);
  }

  function renderExecutionPolicy() {
    return (
      <Show when={computer().kind === "local" || computer().kind === "ssh"}>
        <div class="computer-policy">
          <h3 class="computer-bots__title">{t("settings.computers.policy.title")}</h3>
          <p class="computer-policy__hint">{t("settings.computers.policy.hint")}</p>
          <div class="rows" role="radiogroup" aria-label={t("settings.computers.policy.title")}>
            <For each={policyOrderFor(computer())}>
              {(policy) => (
                <Radio
                  class="row settings-choice"
                  name={`computer_execution_policy_${computer().id}`}
                  value={policy}
                  checked={executionPolicyOf(computer()) === policy}
                  disabled={props.busy}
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
        </div>
      </Show>
    );
  }

  return (
    <>
      {renderScreenGeometry()}
      {renderExecutionPolicy()}
    </>
  );
}
