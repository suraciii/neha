// Which kind of input last moved the User's attention: a pointer press or the
// keyboard. The stylesheet reads the root attribute to decide whether a
// focus-visible stop paints the shared blue ring or only its quiet activation
// feedback. Chromium matches :focus-visible on every focused text control, so
// the browser's pseudo-class cannot answer this question by itself.

export type InputModality = "pointer" | "keyboard";

// Input types whose focus opens a text caret. Other input types (checkbox,
// radio, range, button, ...) are ordinary keyboard-navigable controls, so a
// key pressed on them switches the modality to keyboard.
const TEXT_INPUT_TYPES = new Set(["text", "search", "url", "tel", "email", "password", "number"]);

let listeners: AbortController | undefined;

function setMode(next: InputModality): void {
  const data = document.documentElement.dataset;
  if (data.inputModality !== next) data.inputModality = next;
}

function isContentEditable(node: HTMLElement): boolean {
  if (node.isContentEditable) return true;
  // jsdom does not implement isContentEditable; walk to the nearest editing
  // host so a child of contenteditable behaves the same in tests and browsers.
  const host = node.closest("[contenteditable]");
  if (!host) return false;
  const value = host.getAttribute("contenteditable");
  return value === "" || value === "true" || value === "plaintext-only";
}

function inEditor(node: EventTarget | null | undefined): boolean {
  if (!(node instanceof HTMLElement)) return false;
  if (node instanceof HTMLTextAreaElement) return true;
  if (node instanceof HTMLInputElement) return TEXT_INPUT_TYPES.has(node.type);
  return isContentEditable(node);
}

/**
 * Records the current input modality on `document.documentElement` as
 * `data-input-modality`. Installs document-level capture listeners once;
 * repeated calls are no-ops.
 */
export function installInputModality(): void {
  if (typeof document === "undefined" || listeners) return;
  listeners = new AbortController();
  const options: AddEventListenerOptions = {
    capture: true,
    passive: true,
    signal: listeners.signal,
  };
  const pointer = () => setMode("pointer");
  pointer();
  for (const type of ["pointerdown", "mousedown", "touchstart"]) {
    document.addEventListener(type, pointer, options);
  }
  document.addEventListener(
    "keydown",
    (event) => {
      // Composition and candidate navigation are part of typing, not keyboard
      // navigation of the interface; check them before Tab.
      if (event.isComposing || event.keyCode === 229 || event.key === "Process") return;
      if (event.key === "Tab" || !inEditor(event.composedPath()[0] ?? event.target)) {
        setMode("keyboard");
      }
    },
    options,
  );
}

/** Removes the listeners and root attribute; tests and HMR reinstall after. */
export function resetInputModality(): void {
  listeners?.abort();
  listeners = undefined;
  if (typeof document !== "undefined") delete document.documentElement.dataset.inputModality;
}
