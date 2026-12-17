export interface MenuSeparatorProps {
  class?: string;
}

// A hairline between groups of menu actions.
export default function MenuSeparator(props: MenuSeparatorProps) {
  return (
    <hr
      class={["action-menu__sep", props.class ?? ""].filter(Boolean).join(" ")}
      // biome-ignore lint/a11y/noRedundantRoles: explicit separator role keeps the menu divider contract visible.
      role="separator"
    />
  );
}
