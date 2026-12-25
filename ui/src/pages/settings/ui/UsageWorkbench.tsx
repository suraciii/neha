// One Usage destination for the reader's own Usage and the Space's Usage &
// Limits. An Admin in a Space with other Members keeps the two apart with a
// scope switch; every other reader sees the Personal usage alone.
import { createEffect, createSignal, Show } from "solid-js";
import type {
  Account,
  MemberQuotaMode,
  SpaceQuotaGetResult,
  UsagePeriod,
  UsageSummaryResult,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import type { UsageKind } from "@/shared/lib/usage";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import type { SettingsReadStatus } from "../model/store";
import type { SettingsSectionHead } from "./SettingsDialog";
import ModelCosts from "./settings/ModelCosts";
import SpaceUsageSection from "./settings/SpaceUsageSection";
import UsagePeriodPicker from "./settings/UsagePeriodPicker";
import UsageSection from "./settings/UsageSection";
import type { UsageModelPrice } from "./settings/usagePrice";

type Scope = "personal" | "space";

export interface UsageWorkbenchProps {
  /** Whether the Settings dialog shows this pane. */
  shown: boolean;
  /** A direct link to Space Usage opens this workbench on the Space scope. */
  initialScope?: Scope;
  /** A personal Local Space names its one-person usage simply Usage. */
  soloLocal?: boolean;
  /** Whether this reader administers the Space. */
  administers: boolean;
  /** Whether the Space has another Member, so the Space bill has a reader. */
  multiMember: boolean;
  /** Declares the open pane's head, including the period control. */
  onHead?: (head: SettingsSectionHead | null) => void;
  /** From SettingsState.account. */
  account: Account;
  /** Whether this Space runs worker-backed Hosted Computers. */
  computeSupported: boolean;
  /** A Local Deployment bills no Hosted Compute, so no price or cost is shown. */
  isLocalDeployment?: boolean;
  busy: boolean;
  /** From SettingsState: the reader's own usage. */
  usagePeriod: UsagePeriod;
  myUsageKind: UsageKind;
  myUsage: UsageSummaryResult | null;
  myUsageStatus: SettingsReadStatus;
  onRefreshMyUsage: (period?: UsagePeriod, kind?: UsageKind) => Promise<void>;
  /** Opens the existing Personal Models section when the Member may use it. */
  onOpenPersonalModels?: () => void;
  /** Console `/console/billing` address on a Hosted Deployment, when available. */
  billingUrl?: string | null;
  modelPrice?: UsageModelPrice;
  /** The Models subpage has its own compact reading of the same period. */
  modelOnly?: boolean;
  /** From SettingsState: the Space's usage and monthly limits. */
  spaceUsagePeriod: UsagePeriod;
  spaceUsage: UsageSummaryResult | null;
  spaceUsageStatus: SettingsReadStatus;
  spaceQuota: SpaceQuotaGetResult | null;
  spaceQuotaStatus: SettingsReadStatus;
  onRefreshSpaceUsage: (period?: UsagePeriod) => Promise<void>;
  onRefreshSpaceQuota: () => Promise<void>;
  onSetSpaceQuotaDefault: (limitMicroUsd: number | null) => Promise<boolean>;
  onSetSpaceQuotaMember: (
    userId: string,
    mode: MemberQuotaMode,
    limitMicroUsd: number | null,
  ) => Promise<boolean>;
  onOpenModels: () => void;
}

export default function UsageWorkbench(props: UsageWorkbenchProps) {
  const [chosenScope, setChosenScope] = createSignal<Scope | null>(null);
  const canSwitch = () => !props.soloLocal && props.administers && props.multiMember;
  const shownScope = (): Scope =>
    canSwitch() ? (chosenScope() ?? props.initialScope ?? "personal") : "personal";

  const chooseScope = (next: Scope) => setChosenScope(next);
  const space = () => shownScope() === "space";
  const period = () => (space() ? props.spaceUsagePeriod : props.usagePeriod);
  const status = () => (space() ? props.spaceUsageStatus : props.myUsageStatus);
  const refresh = (next?: UsagePeriod) =>
    space()
      ? props.onRefreshSpaceUsage(next)
      : props.onRefreshMyUsage(next, props.myUsageKind === "compute" ? "all" : undefined);

  // A Compute-only query from the full Usage page cannot answer a Model bill.
  createEffect(
    () => props.shown && props.modelOnly && !space() && props.myUsageKind === "compute",
    (needsModels) => {
      if (needsModels) void props.onRefreshMyUsage(undefined, "all");
    },
  );

  // Leaving the page forgets the chosen scope again, so a later visit starts on
  // the addressed scope (Personal unless a direct link asked for Space).
  createEffect(
    () => props.shown,
    (shown) => {
      if (!shown) setChosenScope(null);
    },
  );

  // Opening the Usage page reads the reader's own bill through the settings
  // model. The Space bill is read on the direct Space address; every later
  // switch into the Space scope asks for a fresh usage summary and quota.
  createEffect(
    () => [props.shown && canSwitch() ? shownScope() : null, props.modelOnly] as const,
    ([scope, compact], prior) => {
      if (scope === "space" && prior?.[0] === "personal") {
        void props.onRefreshSpaceUsage();
        if (!compact) void props.onRefreshSpaceQuota();
      }
    },
  );

  const scopePicker = () => (
    <Show when={props.shown && canSwitch()}>
      <SegmentedControl<Scope>
        class="settings-workbench__scope"
        label={t("settings.usage.workbench.scope")}
        value={shownScope()}
        onChange={chooseScope}
        items={[
          { value: "personal", label: t("settings.usage.workbench.personal") },
          {
            value: "space",
            label: t(
              props.modelOnly ? "settings.usage.models.shared" : "settings.usage.workbench.space",
            ),
          },
        ]}
      />
    </Show>
  );

  return (
    <div class="settings-section settings-workbench settings-usage-workbench">
      <Show when={props.shown && props.modelOnly}>
        <div class="model-costs__head">
          {scopePicker()}
          <UsagePeriodPicker
            period={period()}
            disabled={status() === "loading"}
            onPeriod={refresh}
          />
        </div>
        <ModelCosts
          scope={space() ? "space" : "me"}
          period={period()}
          status={status()}
          summary={
            space() ? props.spaceUsage : props.myUsageKind === "compute" ? null : props.myUsage
          }
          modelPrice={props.modelPrice}
          onRetry={() => refresh()}
        />
      </Show>
      <Show when={props.shown && !props.modelOnly}>
        {scopePicker()}
        {/* One pane at a time owns the shared head; the hidden pane's cleanup
            must not clear the head the visible one just declared. */}
        <Show when={shownScope() === "personal"}>
          <UsageSection
            shown
            modelPrice={props.modelPrice}
            onHead={props.onHead}
            soloLocal={props.soloLocal}
            period={props.usagePeriod}
            kind={props.myUsageKind}
            summary={props.myUsage}
            status={props.myUsageStatus}
            admin={props.administers}
            isLocalDeployment={props.isLocalDeployment}
            billingUrl={props.billingUrl}
            onOpenPersonalModels={props.onOpenPersonalModels}
            computeSupported={props.computeSupported}
            onPeriod={async (period) => {
              await props.onRefreshMyUsage(period);
            }}
            onKind={async (kind) => {
              await props.onRefreshMyUsage(undefined, kind);
            }}
            onRefresh={async () => {
              await props.onRefreshMyUsage();
            }}
          />
        </Show>
        <Show when={shownScope() === "space"}>
          <SpaceUsageSection
            shown
            modelPrice={props.modelPrice}
            onHead={props.onHead}
            account={props.account}
            period={props.spaceUsagePeriod}
            summary={props.spaceUsage}
            summaryStatus={props.spaceUsageStatus}
            quota={props.spaceQuota}
            quotaStatus={props.spaceQuotaStatus}
            computeSupported={props.computeSupported}
            isLocalDeployment={props.isLocalDeployment}
            busy={props.busy}
            onPeriod={async (period) => {
              await props.onRefreshSpaceUsage(period);
            }}
            onRefresh={async () => {
              await Promise.all([props.onRefreshSpaceUsage(), props.onRefreshSpaceQuota()]);
            }}
            onSetDefaultLimit={props.onSetSpaceQuotaDefault}
            onSetMemberLimit={props.onSetSpaceQuotaMember}
            onOpenModels={props.onOpenModels}
          />
        </Show>
      </Show>
    </div>
  );
}
