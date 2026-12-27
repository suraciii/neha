import { type Accessor, createEffect, createSignal, onCleanup } from "solid-js";
import { createMediaQuery } from "@/shared/lib/interaction";

export interface ComposerFitOptions {
  draft: Accessor<string>;
  form: Accessor<HTMLFormElement | undefined>;
  input: Accessor<HTMLTextAreaElement | undefined>;
}

const LINE_BREAK = /\r|\n|\u2028|\u2029/;
const PHONE_QUERY = "(max-width: 560px)";
const GROUP_PHONE_QUERY = "(max-width: 900px)";

// A phone draft takes its own row above the controls only when it needs more
// than one line. The check reads the real field in the compact row: the
// temporary class is removed before the next frame, so the stacked width never
// feeds back into the decision. A draft that fits at the compact width
// collapses again when it is deleted, and a width change re-measures. Both a
// one-to-one Chat and a Group keep this pill while the draft fits.
export function useComposerFit(options: ComposerFitOptions): Accessor<boolean> {
  const [multiline, setMultiline] = createSignal(false);
  const phone = createMediaQuery(PHONE_QUERY);
  const groupPhone = createMediaQuery(GROUP_PHONE_QUERY);
  let scheduled = false;
  let disposed = false;

  onCleanup(() => {
    disposed = true;
  });

  function active(form: HTMLFormElement | undefined): form is HTMLFormElement {
    if (!form) return false;
    if (form.classList.contains("composer--group") || form.closest(".chat--group")) {
      return groupPhone();
    }
    return phone() && !!form.closest(".chat--single");
  }

  function measure() {
    scheduled = false;
    if (disposed) return;
    const form = options.form();
    const input = options.input();
    const draft = options.draft();
    if (!active(form) || !input || draft === "") {
      setMultiline(false);
      return;
    }
    if (LINE_BREAK.test(draft)) {
      setMultiline(true);
      return;
    }
    // The class restores the compact row and its one-row box for one
    // synchronous layout read. Comparing the overflow against the box reads
    // the real field instead of predicting its width or line height.
    form.classList.add("composer--measuring");
    let wraps = false;
    try {
      wraps = input.clientHeight > 0 && input.scrollHeight > input.clientHeight + 1;
    } finally {
      form.classList.remove("composer--measuring");
    }
    setMultiline(wraps);
  }

  function schedule() {
    if (scheduled || disposed) return;
    scheduled = true;
    queueMicrotask(measure);
  }

  createEffect(
    () => {
      const form = options.form();
      return active(form) ? { input: options.input(), draft: options.draft() } : null;
    },
    (activeNow) => {
      if (activeNow) schedule();
      else setMultiline(false);
    },
  );

  createEffect(
    () => {
      const form = options.form();
      const input = options.input();
      return active(form) ? { form, input } : undefined;
    },
    (scope) => {
      if (!scope?.form) return;
      const observer =
        typeof ResizeObserver === "function" ? new ResizeObserver(schedule) : undefined;
      observer?.observe(scope.form);
      if (scope.input) observer?.observe(scope.input);
      const fonts =
        typeof document !== "undefined" && "fonts" in document ? document.fonts : undefined;
      const onFonts = () => schedule();
      fonts?.addEventListener("loadingdone", onFonts);
      void fonts?.ready.then(onFonts);
      return () => {
        observer?.disconnect();
        fonts?.removeEventListener("loadingdone", onFonts);
      };
    },
  );

  return multiline;
}
