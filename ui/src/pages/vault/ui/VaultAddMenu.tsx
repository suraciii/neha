// The add menu: the entries a User saves most often, then the technical ones.
// Choosing a type opens its form as a page, so the list stays behind one Back.
import { createSignal, For, Show } from "solid-js";
import type { VaultTemplate } from "@/shared/api";
import { t } from "@/shared/i18n";
import { vaultTemplateLabel } from "@/shared/lib/vault";
import Icon, { type IconName } from "@/shared/ui/Icon";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";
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
  const technical = VAULT_TEMPLATES.filter(
    (template) => !VAULT_EVERYDAY_TEMPLATES.includes(template),
  );

  function choice(template: VaultTemplate) {
    return (
      <MenuItem
        class="vault-add__item"
        icon={templateIcon[template]}
        label={vaultTemplateLabel(template) ?? template}
        onSelect={() => props.onPick(template)}
      />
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
        onClick={() => setOpen(!open())}
        onKeyDown={(event) => {
          // A keyboard reader opens the list from the control it stands on.
          if (open() || event.key !== "ArrowDown") return;
          event.preventDefault();
          setOpen(true);
        }}
      >
        <Icon name="plus" size="sm" />
        <Show when={!props.compact}>
          <span>{t("vault.add")}</span>
        </Show>
      </button>
      <MenuPanel
        anchor={anchor()}
        open={open()}
        onClose={() => setOpen(false)}
        align="end"
        minWidth={216}
        label={t("vault.add")}
        class="vault-add__pop"
      >
        <For each={VAULT_EVERYDAY_TEMPLATES}>{choice}</For>
        <hr class="vault-add__rule" />
        <p class="vault-add__label">{t("vault.add.technical")}</p>
        <For each={technical}>{choice}</For>
      </MenuPanel>
    </>
  );
}
