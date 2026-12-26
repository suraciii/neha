// The Settings Provider directory: one search field over a compact row per
// vendor, an already-added Provider found by the same search, and a custom
// endpoint always one press away. The model owns the rows; this view draws them
// and keeps the keyboard moving between the field and the rows.
import { For, Show } from "solid-js";
import type { CatalogVendor } from "@/shared/api";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import ProviderMark from "@/shared/ui/ProviderMark";
import SearchInput from "@/shared/ui/SearchInput";
import type { DirectoryRow, ProviderConnectModel } from "./createProviderConnectModel";

// A second endpoint on one vendor, beside the row of the account already
// connected. One Provider per vendor is a shortcut, never a limit: a gateway or
// a team account on the same vendor stays one explicit press away.
function AttachAction(props: {
  model: ProviderConnectModel;
  row: DirectoryRow;
  vendor: CatalogVendor;
}) {
  return (
    <button
      type="button"
      class="provider-directory__attach"
      name={`attach:${props.vendor.id}`}
      aria-label={t("settings.models.quick.added.another", { name: props.row.label })}
      onClick={() => props.model.pickVendor(props.vendor)}
    >
      <Icon name="plus" size="sm" />
    </button>
  );
}

export default function ProviderDirectoryStep(props: { model: ProviderConnectModel }) {
  const m = props.model;
  let field: HTMLInputElement | undefined;
  let rows: HTMLDivElement | undefined;
  // Only the primary choice of a row takes arrow-key focus; the secondary
  // "connect another" action stays reachable by Tab, never in the arrow order.
  const choices = () =>
    Array.from(rows?.querySelectorAll<HTMLButtonElement>(".provider-directory__choice") ?? []);

  function filter(value: string) {
    m.setVendorQuery(value);
    if (rows) rows.scrollTop = 0;
  }

  function openRow(index: number) {
    const target = choices()[index];
    target?.focus();
  }

  // A query that names exactly one Provider is a complete choice: Enter in the
  // field takes it instead of asking for a second keypress.
  function fromField(event: KeyboardEvent) {
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === "ArrowDown") {
      event.preventDefault();
      openRow(0);
      return;
    }
    if (event.key !== "Enter") return;
    // Never let a search submit the surrounding connection form.
    event.preventDefault();
    const results = choices();
    if (m.vendorQuery().trim() && results.length === 1) results[0]?.click();
  }

  function withinRows(event: KeyboardEvent) {
    if (event.isComposing || event.keyCode === 229) return;
    if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
    const all = choices();
    const current = all.indexOf(event.currentTarget as HTMLButtonElement);
    if (current < 0) return;
    event.preventDefault();
    if (event.key === "ArrowUp" && current === 0) {
      field?.focus();
      return;
    }
    const next =
      event.key === "Home"
        ? 0
        : event.key === "End"
          ? all.length - 1
          : event.key === "ArrowDown"
            ? Math.min(current + 1, all.length - 1)
            : current - 1;
    all[next]?.focus();
  }

  // The picked vendor keeps one quiet line naming it and the way back to the
  // directory, so a first connect embedded on the page never traps the reader
  // in one vendor's API-key step.
  const picked = () => {
    const entry = m.known();
    if (entry === undefined) return null;
    return (
      <div class="provider-catalog__picked">
        <ProviderMark name={entry.name} vendor={entry.id} />
        <span class="provider-catalog__picked-name">{m.displayVendorName(entry)}</span>
        <Button variant="link" onClick={m.changeVendor}>
          {t("settings.models.quick.backToDirectory")}
        </Button>
      </div>
    );
  };

  return (
    <Show when={m.known()} fallback={<Directory />}>
      {picked()}
    </Show>
  );

  function Directory() {
    return (
      <section class="provider-directory" aria-label={t("settings.providers.vendor")}>
        <div class="provider-directory__head">
          <SearchInput
            name="vendor_search"
            ariaLabel={t("settings.models.quick.directorySearch")}
            placeholder={t("settings.models.quick.directorySearch")}
            value={m.vendorQuery()}
            onInput={filter}
            onKeyDown={fromField}
            ref={(element) => {
              field = element;
            }}
            spellcheck={false}
          />
        </div>
        <div
          class="provider-directory__rows"
          ref={(element) => {
            rows = element;
          }}
        >
          <For
            each={m.directoryRows()}
            fallback={
              <p class="provider-directory__empty caption" role="status">
                {m.vendorQuery().trim() === ""
                  ? t(
                      m.props.voiceOnly
                        ? "settings.models.quick.voiceOnly"
                        : "settings.models.quick.directoryEmpty",
                    )
                  : t("settings.models.quick.empty", { query: m.vendorQuery().trim() })}
              </p>
            }
          >
            {(row) => (
              <div class="provider-directory__row">
                <button
                  type="button"
                  class="provider-directory__choice"
                  name={
                    row.provider === null ? `vendor:${row.vendor?.id}` : `show:${row.provider.id}`
                  }
                  aria-label={
                    row.provider === null || row.vendor === null
                      ? row.label
                      : t("settings.models.quick.added.view", { name: row.label })
                  }
                  onClick={() => m.activateDirectoryRow(row)}
                  onKeyDown={withinRows}
                >
                  <ProviderMark
                    name={row.vendor?.name ?? row.provider?.name ?? row.label}
                    vendor={row.vendor?.id ?? row.provider?.vendor ?? null}
                  />
                  <span class="provider-directory__label">
                    {row.label}
                    <Show when={row.alias}>
                      <small class="provider-directory__alias">{row.alias}</small>
                    </Show>
                  </span>
                  <Show when={row.provider !== null} fallback={<Icon name="plus" size="sm" />}>
                    <span class="provider-directory__state">
                      {t("settings.models.quick.added")}
                    </span>
                    <Icon name="chevron-right" size="sm" />
                  </Show>
                </button>
                {/* One Provider per vendor is a shortcut, not a limit: a second
                  endpoint on a vendor already connected, such as a gateway or a
                  team account, stays one explicit press away. */}
                <Show when={row.connected ? row.vendor : null}>
                  {(entry) => <AttachAction model={m} row={row} vendor={entry()} />}
                </Show>
              </div>
            )}
          </For>
        </div>
        <div class="provider-directory__foot">
          <Show when={m.directoryRemaining() > 0}>
            <span class="caption" role="status">
              {t("settings.models.quick.directoryRemaining", { count: m.directoryRemaining() })}
            </span>
          </Show>
          <Button variant="link" onClick={() => m.chooseMode("custom")}>
            {t("setup.provider.custom")}
          </Button>
        </div>
      </section>
    );
  }
}
