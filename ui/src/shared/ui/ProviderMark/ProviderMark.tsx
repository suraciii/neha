import { Show } from "solid-js";
import Icon from "@/shared/ui/Icon";
import "./ProviderMark.css";

// Two letters that stand for a Provider in the connected list and the quick-add
// grid: a monogram, not a brand logo. The design system stays monochrome, so
// the mark carries no vendor colour and reads the same in both themes.
export function providerMonogram(name: string): string {
  const trimmed = name.trim();
  // A host such as 127.0.0.1 has no letters to remember; it wears the server
  // mark instead of a number that would read as a name.
  if (!/[A-Za-z\u4e00-\u9fff]/.test(trimmed)) return "";
  const words = trimmed.match(/[A-Z]+(?![a-z])|[A-Z]?[a-z]+|\d+/g) ?? [];
  const [first, second] = words;
  if (first !== undefined && second !== undefined) {
    return (first.charAt(0) + second.charAt(0)).toUpperCase();
  }
  return trimmed.slice(0, 2).toUpperCase();
}

export default function ProviderMark(props: { name: string; size?: "sm" | "md" }) {
  return (
    <span class={`provider-mark provider-mark--${props.size ?? "md"}`} aria-hidden="true">
      <Show when={providerMonogram(props.name)} fallback={<Icon name="server" size="sm" />}>
        {(mark) => mark()}
      </Show>
    </span>
  );
}
