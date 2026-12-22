// The Computers list page: the caller's Computers as one row per machine, the
// This-computer setup card, and the list's loading, error, and empty states.
// The section owns the page flow; the model owns each row's words and state.
import { For, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import EmptyState from "@/shared/ui/EmptyState";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import { kindOf, sharingOf } from "./presentation";
import ThisComputerSetup from "./ThisComputerSetup";
import type { ComputersViewContext } from "./types";

export default function ComputerListView(props: { ctx: ComputersViewContext }) {
  const ctx = props.ctx;
  const sectionProps = ctx.props;
  const { pairing, model } = ctx;
  const {
    showThisComputerSetup,
    managed,
    displayName,
    statusTone,
    listStatusText,
    computeSupported,
  } = model;
  const { isThisComputer } = pairing;

  return (
    <>
      <Show when={!sectionProps.mobile && !sectionProps.onHead}>
        <IconButton
          icon="plus"
          variant="quiet"
          class="computers-add-trigger"
          label={t("settings.computers.add.own")}
          ref={(element) => ctx.setAddTrigger(element)}
          onClick={() => ctx.openAdd()}
        />
      </Show>

      <Show when={sectionProps.status === "idle" || sectionProps.status === "loading"}>
        <p class="rows__empty" role="status">
          {t("common.loading")}
        </p>
      </Show>
      <Show when={sectionProps.status === "error"}>
        <Banner
          tone="error"
          retryLabel={t("common.retry")}
          retryDisabled={sectionProps.busy}
          onRetry={() => void sectionProps.onRefresh()}
        >
          {t("settings.read.error")}
        </Banner>
      </Show>

      <ThisComputerSetup ctx={ctx} />

      <Show
        when={sectionProps.status === "ready" && managed().length === 0 && !showThisComputerSetup()}
      >
        <EmptyState
          class="computers-empty"
          title={t("settings.computers.empty.title")}
          description={t("settings.computers.empty.body")}
          size="sm"
          align="start"
        />
      </Show>

      <Show when={managed().length > 0}>
        <div class="computers-list">
          <For each={managed()}>
            {(computer) => (
              <button
                class="computers-row"
                type="button"
                data-computer={computer.id}
                aria-label={t("settings.computers.row.open", {
                  name: displayName(computer),
                  state: listStatusText(computer),
                })}
                ref={(element) => ctx.rowButtons.set(computer.id, element)}
                onClick={() => ctx.openDetail(computer)}
              >
                <span class="computers-row__icon" aria-hidden="true">
                  <Icon name={computer.kind === "ssh" ? "server" : "monitor"} size="lg" />
                </span>
                <span class="computers-row__text">
                  <span class="computers-row__line">
                    <span class="computers-row__name">{displayName(computer)}</span>
                    <Show when={isThisComputer(computer)}>
                      <Badge>{t("settings.computers.thisComputer")}</Badge>
                    </Show>
                  </span>
                  <span class="computers-row__meta">
                    {kindOf(computer)} · {sharingOf(computer)}
                  </span>
                </span>
                <span class={`computer-state is-${statusTone(computer)}`}>
                  <span class="computer-state__dot" aria-hidden="true" />
                  {listStatusText(computer)}
                </span>
                <Icon name="chevron-right" size="sm" class="computers-row__chevron" />
              </button>
            )}
          </For>
        </div>
        <Show
          when={
            computeSupported() &&
            sectionProps.computersCapability.always_on &&
            managed().some((computer) => computer.kind === "hosted")
          }
        >
          <p class="panel__note">{t("settings.computers.admin.alwaysOn")}</p>
        </Show>
      </Show>

      <Show when={sectionProps.mobile}>
        <button
          class="computers-add-trigger computers-add-row"
          type="button"
          ref={(element) => ctx.setAddTrigger(element)}
          onClick={() => ctx.openAdd()}
        >
          <Icon name="plus" />
          <span>{t("settings.computers.add.own")}</span>
        </button>
      </Show>
    </>
  );
}
