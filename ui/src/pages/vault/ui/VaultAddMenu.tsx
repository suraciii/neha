// The add menu follows the same order as the list's filters.
// Choosing a type opens its form as a page, so the list stays behind one Back.
import { createSignal, For } from "solid-js";
import type { VaultTemplate } from "@/shared/api";
import { t } from "@/shared/i18n";
import { vaultTemplateLabel } from "@/shared/lib/vault";
import Button from "@/shared/ui/Button";
import type { IconName } from "@/shared/ui/Icon";
import { MenuItem, MenuPanel, MenuSeparator } from "@/shared/ui/Menu";
import { OTHER_TEMPLATES, PRIMARY_TEMPLATES } from "../model/templates";

/** The mark a credential carries wherever a row or a menu shows its type. */
export const templateIcon: Record<VaultTemplate, IconName> = {
  login: "globe",
  card: "credit-card",
  contact: "users",
  secret: "key",
  ssh: "terminal",
  database: "server",
  custom: "grid",
};

export default function VaultAddMenu(props: {
  onPick: (template: VaultTemplate) => void;
  label: string;
}) {
  const [open, setOpen] = createSignal(false);
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();

  function choice(template: VaultTemplate) {
    return (
      <MenuItem
        icon={templateIcon[template]}
        label={vaultTemplateLabel(template) ?? template}
        onSelect={() => props.onPick(template)}
      />
    );
  }

  return (
    <>
      <Button
        ref={setAnchor}
        variant="primary"
        size="sm"
        class="vault__add"
        ariaLabel={t("vault.add")}
        ariaHasPopup="menu"
        ariaExpanded={open()}
        iconEnd="chevron-down"
        onClick={() => setOpen(!open())}
        onKeyDown={(event) => {
          // A keyboard reader opens the list from the control it stands on.
          if (open() || event.key !== "ArrowDown") return;
          event.preventDefault();
          setOpen(true);
        }}
      >
        {props.label}
      </Button>
      <MenuPanel
        anchor={anchor()}
        open={open()}
        onClose={() => setOpen(false)}
        align="end"
        minWidth={200}
        label={t("vault.add")}
        class="vault-add__pop"
      >
        <For each={PRIMARY_TEMPLATES}>{choice}</For>
        <MenuSeparator />
        <For each={OTHER_TEMPLATES}>{choice}</For>
      </MenuPanel>
    </>
  );
}
