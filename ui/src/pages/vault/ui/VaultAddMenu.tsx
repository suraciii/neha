// The add menu: the entries a User saves most often, then the technical ones.
// Choosing a type opens its form as a page, so the list stays behind one Back.
import { createSignal, For, Show } from "solid-js";
import type { VaultTemplate } from "@/shared/api";
import { t } from "@/shared/i18n";
import { vaultTemplateLabel } from "@/shared/lib/vault";
import Icon, { type IconName } from "@/shared/ui/Icon";
import Popover from "@/shared/ui/Popover";
import { VAULT_EVERYDAY_TEMPLATES, VAULT_TEMPLATES } from "../model/templates";

/** The mark a credential carries wherever a row or a menu shows its type. */
export const templateIcon: Record<VaultTemplate, IconName> = {
  login: "globe",
  contact: "users",
  secret: "key",
  ssh: "terminal",
  database: "server",
  custom: "grid",
};

export default function VaultAddMenu(props: {
  onPick: (template: VaultTemplate) => void;
  // A head-sized control shows the mark alone; a toolbar adds the words.
  compact?: boolean;
  buttonClass?: string;
}) {
  const [open, setOpen] = createSignal(false);
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
  let panel: HTMLDivElement | undefined;
  const technical = VAULT_TEMPLATES.filter(
    (template) => !VAULT_EVERYDAY_TEMPLATES.includes(template),
  );

  function close(restore = false) {
    setOpen(false);
    if (restore) anchor()?.focus();
  }

  function items(): HTMLButtonElement[] {
    return Array.from(panel?.querySelectorAll<HTMLButtonElement>("[role='menuitem']") ?? []);
  }

  // The panel mounts in a portal after this frame, so a keyboard opening waits
  // for its items before moving the cursor into them.
  function reveal(focusFirst = false) {
    setOpen(true);
    if (!focusFirst) return;
    queueMicrotask(() => items()[0]?.focus());
    setTimeout(() => items()[0]?.focus());
  }

  function onKeyDown(event: KeyboardEvent) {
    if (!open()) {
      if (event.key === "ArrowDown") {
        event.preventDefault();
        reveal(true);
      }
      return;
    }
    const all = items();
    const current = all.indexOf(document.activeElement as HTMLButtonElement);
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const step = event.key === "ArrowDown" ? 1 : -1;
      const next =
        current < 0 ? (step > 0 ? 0 : all.length - 1) : (current + step + all.length) % all.length;
      all[next]?.focus();
    } else if (event.key === "Home" || event.key === "End") {
      event.preventDefault();
      all[event.key === "Home" ? 0 : all.length - 1]?.focus();
    } else if (event.key === "Tab") {
      close();
    }
  }

  function pick(template: VaultTemplate) {
    setOpen(false);
    props.onPick(template);
  }

  function choice(template: VaultTemplate) {
    return (
      <button type="button" role="menuitem" class="vault-add__item" onClick={() => pick(template)}>
        <Icon name={templateIcon[template]} size="sm" />
        <span>{vaultTemplateLabel(template) ?? template}</span>
      </button>
    );
  }

  return (
    <>
      <button
        ref={setAnchor}
        type="button"
        class={props.buttonClass ?? "btn btn--quiet"}
        aria-label={t("vault.add")}
        title={props.compact ? t("vault.add") : undefined}
        aria-haspopup="menu"
        aria-expanded={open() ? "true" : "false"}
        onClick={() => {
          if (open()) close();
          else reveal();
        }}
        onKeyDown={onKeyDown}
      >
        <Icon name="plus" size="sm" />
        <Show when={!props.compact}>
          <span>{t("vault.add")}</span>
        </Show>
      </button>
      <Popover
        anchor={anchor()}
        open={open()}
        onClose={() => close(true)}
        align="end"
        minWidth={216}
        role="menu"
        label={t("vault.add")}
        class="vault-add__pop"
      >
        <div ref={panel}>
          <For each={VAULT_EVERYDAY_TEMPLATES}>{choice}</For>
          <hr class="vault-add__rule" />
          <p class="vault-add__label">{t("vault.add.technical")}</p>
          <For each={technical}>{choice}</For>
        </div>
      </Popover>
    </>
  );
}
