// Each add stage owns its form. The section keeps navigation, focus and the
// non-secret drafts that survive moving between Settings panes.
import { Show } from "solid-js";
import type { Computer } from "@/shared/api";
import { t } from "@/shared/i18n";
import { formatCreditsHourlyRate, formatHourlyRate } from "@/shared/lib/usage";
import { Field, Input } from "@/shared/ui/Field";
import IconButton from "@/shared/ui/IconButton";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import SubpageFormFoot from "@/shared/ui/SubpageFormFoot";
import SshComputerForm from "../SshComputerForm";
import ComputerAddGuide from "./ComputerAddGuide";
import ComputerPairView from "./ComputerPairView";
import type { ComputersViewContext } from "./types";

export default function ComputerAddView(props: { ctx: ComputersViewContext }) {
  const ctx = props.ctx;
  const sectionProps = ctx.props;
  const { state, model } = ctx;
  const {
    addStage,
    addOrigin,
    computerName,
    setComputerName,
    computerSharing,
    setComputerSharing,
  } = state;
  const { computeSupported, computeRate, desktopQuotaFull } = model;

  async function createComputer() {
    const name = computerName().trim();
    if (name === "" || sectionProps.busy || desktopQuotaFull()) return;
    sectionProps.onNote(null);
    if (await sectionProps.onCreate({ name, sharing: computerSharing() })) {
      setComputerName("");
      setComputerSharing("exclusive");
      sectionProps.onNote("settings.computers.create.done");
      ctx.leaveAdd();
    }
  }

  return (
    <div
      class="computers-add"
      ref={(element) => {
        ctx.setAddBody(element);
      }}
    >
      <Show
        when={addOrigin() !== "edit"}
        fallback={
          <Show when={!sectionProps.onHead}>
            <h3 class="computers-add__title">{ctx.addStageTitle()}</h3>
          </Show>
        }
      >
        <Show when={!sectionProps.onHead}>
          <div class="computers-add__head">
            <IconButton
              icon="chevron-left"
              label={t("common.back")}
              class="computers-add__back"
              ref={(element) => {
                ctx.setAddBack(element);
              }}
              onClick={() => ctx.backFromAdd()}
            />
            <h2 class="computers-add__title" aria-live="polite">
              {ctx.addStageTitle()}
            </h2>
          </div>
        </Show>
      </Show>

      <Show when={addStage() === "choose"}>
        <ComputerAddGuide ctx={ctx} />
      </Show>

      <Show when={addStage() === "pair"}>
        <ComputerPairView ctx={ctx} />
      </Show>

      <Show when={addStage() === "hosted"}>
        <form
          class="panel__form computers-add__stage"
          onSubmit={(event) => {
            event.preventDefault();
            void createComputer();
          }}
        >
          <div class="field-row">
            <Field label={t("settings.computers.create.name")} forId="computer-name">
              <Input
                id="computer-name"
                name="computer_name"
                maxlength={64}
                value={computerName()}
                onInput={(event) => setComputerName(event.currentTarget.value)}
              />
            </Field>
            <Field label={t("settings.computers.create.sharing")} forId="computer-sharing">
              <SegmentedControl<Computer["sharing"]>
                label={t("settings.computers.create.sharing")}
                value={computerSharing()}
                items={[
                  {
                    value: "shared",
                    label: t("settings.computers.sharing.shared"),
                  },
                  {
                    value: "exclusive",
                    label: t("settings.computers.sharing.exclusive"),
                  },
                ]}
                onChange={setComputerSharing}
              />
            </Field>
          </div>
          <span class="field__hint">
            {t(
              computerSharing() === "shared"
                ? "settings.computers.create.sharedHint"
                : "settings.computers.create.exclusiveHint",
            )}
          </span>
          <Show when={!sectionProps.isLocalDeployment && computeSupported()}>
            <span class="field__hint">
              {computeRate() > 0
                ? t(
                    sectionProps.computersCapability.compute_billed_in_credits
                      ? "settings.computers.create.rateCredits"
                      : "settings.computers.create.rate",
                    {
                      rate: sectionProps.computersCapability.compute_billed_in_credits
                        ? formatCreditsHourlyRate(computeRate())
                        : formatHourlyRate(computeRate()),
                    },
                  )
                : t("settings.computers.create.free")}
            </span>
          </Show>
          <span class="field__hint">
            {t(
              sectionProps.computersCapability.limit === 1
                ? "settings.computers.hosted.quota.one"
                : "settings.computers.hosted.quota",
              {
                used: sectionProps.computersCapability.used,
                limit: sectionProps.computersCapability.limit,
              },
            )}
          </span>
          <Show
            when={sectionProps.computersCapability.used >= sectionProps.computersCapability.limit}
          >
            <span class="field__error" role="alert">
              {t("settings.computers.hosted.userFull")}
            </span>
          </Show>
          <Show
            when={
              sectionProps.computersCapability.used < sectionProps.computersCapability.limit &&
              sectionProps.computersCapability.space_used >=
                sectionProps.computersCapability.space_limit
            }
          >
            <span class="field__error" role="alert">
              {t("settings.computers.hosted.full")}
            </span>
          </Show>
          <Show when={sectionProps.computersCapability.always_on}>
            <span class="field__hint">{t("settings.computers.admin.alwaysOn")}</span>
          </Show>
          <SubpageFormFoot
            cancelLabel={t("common.cancel")}
            onCancel={() => ctx.backFromAdd()}
            confirmLabel={
              sectionProps.busy ? t("common.working") : t("settings.computers.create.action")
            }
            type="submit"
            busy={sectionProps.busy}
            confirmDisabled={computerName().trim() === "" || desktopQuotaFull()}
          />
        </form>
      </Show>

      <Show when={addStage() === "ssh"}>
        <div class="computers-add__stage">
          <SshComputerForm
            state={state}
            computers={sectionProps.computers}
            busy={sectionProps.busy}
            onPendingChange={ctx.setSshBusy}
            onProbe={sectionProps.onProbeSsh}
            publicHostsOnly={sectionProps.publicHostsOnly === true}
            onCreate={sectionProps.onCreateSsh}
            onUpdate={sectionProps.onUpdateSsh}
            onNote={sectionProps.onNote}
            onClose={() => ctx.closeSshStage()}
          />
        </div>
      </Show>
    </div>
  );
}
