import type { JSX } from "@solidjs/web";
import { createUniqueId, Show } from "solid-js";
import Icon from "@/shared/ui/Icon";
import "./SettingsGroup.css";

// A choice with consequences stays collapsed to its confirmed value. The
// summary is a real button so the whole row opens with a pointer or a keyboard,
// and the options themselves are removed from the page until asked for.
export default function Fold(props: {
  label: string;
  note?: string;
  value: string;
  open: boolean;
  onToggle: () => void;
  children: JSX.Element;
}) {
  const id = createUniqueId();
  return (
    <div class={`settings-fold${props.open ? " settings-fold--open" : ""}`}>
      <button
        class="settings-fold__summary"
        type="button"
        aria-expanded={props.open ? "true" : "false"}
        aria-controls={id}
        onClick={props.onToggle}
      >
        <span class="settings-fold__text">
          <span class="settings-fold__label">{props.label}</span>
          <Show when={props.note}>
            {(note) => <span class="settings-fold__note">{note()}</span>}
          </Show>
        </span>
        <span class="settings-fold__value">
          <span>{props.value}</span>
          <Icon name="chevron-down" size="sm" />
        </span>
      </button>
      <Show when={props.open}>
        <div class="settings-fold__body" id={id}>
          {props.children}
        </div>
      </Show>
    </div>
  );
}
