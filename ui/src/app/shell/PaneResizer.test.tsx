import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createEffect, createSignal, flush, Show } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import PaneResizer from "./PaneResizer";
import { createPaneWidths, PANE_WIDTH_STORAGE_KEY, type PaneStorage } from "./paneWidths";

beforeEach(() => localStorage.clear());
afterEach(() => cleanup());

function Shell(props: {
  viewport: number;
  panelOpen: boolean;
  storage: PaneStorage;
  onClose?: () => void;
}) {
  const layout = createPaneWidths({ viewport: () => props.viewport, storage: props.storage });
  createEffect(
    () => props.panelOpen,
    (open) => layout.setPanelVisible(open),
  );
  return (
    <div class="app" style={layout.style()}>
      <div class="roster" />
      <PaneResizer
        side="roster"
        layout={layout}
        label="Bot list width"
        hint="Drag to resize"
        controls="roster"
        valueText={(width) => `${width} pixels`}
      />
      <main class="main">
        <div class="chat-pane" />
        <Show when={props.panelOpen}>
          <PaneResizer
            side="panel"
            layout={layout}
            label="Bot details width"
            hint="Drag to resize"
            controls="bot-sidebar"
            valueText={(width) => `${width} pixels`}
            onClose={props.onClose}
          />
          <aside class="computer" />
        </Show>
      </main>
    </div>
  );
}

function renderShell(
  options: { viewport?: number; panelOpen?: boolean; onClose?: () => void } = {},
) {
  const [viewport, setViewport] = createSignal(options.viewport ?? 1440);
  const [panelOpen, setPanelOpen] = createSignal(options.panelOpen ?? true);
  const view = render(() => (
    <Shell
      viewport={viewport()}
      panelOpen={panelOpen()}
      storage={localStorage}
      onClose={options.onClose}
    />
  ));
  flush();
  return { view, setViewport, setPanelOpen };
}

type View = ReturnType<typeof render>;

function handle(view: View, side: "roster" | "panel"): HTMLElement {
  const found = view.container.querySelector<HTMLElement>(`.pane-resizer--${side}`);
  if (!found) throw new Error(`no ${side} separator`);
  return found;
}

function cssWidth(view: View, property: string): string | undefined {
  return view.container.querySelector<HTMLElement>(".app")?.style.getPropertyValue(property) ?? "";
}

function stored(): unknown {
  const raw = localStorage.getItem(PANE_WIDTH_STORAGE_KEY);
  return raw === null ? null : JSON.parse(raw);
}

function pointer(
  type: string,
  clientX: number,
  options: { pointerId?: number; pointerType?: string } = {},
): MouseEvent {
  const event = new MouseEvent(type, {
    bubbles: true,
    cancelable: true,
    clientX,
    button: 0,
  });
  Object.defineProperties(event, {
    pointerId: { value: options.pointerId ?? 1 },
    pointerType: { value: options.pointerType ?? "mouse" },
    isPrimary: { value: true },
  });
  return event;
}

describe("the pane separator", () => {
  it("exposes a vertical separator with the column's bounds and value", () => {
    const { view } = renderShell({ viewport: 1440, panelOpen: true });
    const roster = handle(view, "roster");
    expect(roster.getAttribute("role")).toBe("separator");
    expect(roster.getAttribute("aria-orientation")).toBe("vertical");
    expect(roster.getAttribute("aria-label")).toBe("Bot list width");
    expect(roster.getAttribute("aria-controls")).toBe("roster");
    expect(roster.getAttribute("aria-valuemin")).toBe("240");
    expect(roster.getAttribute("aria-valuemax")).toBe("460");
    expect(roster.getAttribute("aria-valuenow")).toBe("316");
    expect(roster.getAttribute("aria-valuetext")).toBe("316 pixels");
    expect(roster.getAttribute("tabindex")).toBe("0");
    expect(handle(view, "panel").getAttribute("aria-valuemax")).toBe("560");
  });

  it("follows a touch drag, commits on release, and leaves the other column alone", () => {
    const { view } = renderShell({ viewport: 1440, panelOpen: true });
    const roster = handle(view, "roster");
    const panel = handle(view, "panel");

    flush(() =>
      fireEvent(roster, pointer("pointerdown", 300, { pointerType: "touch", pointerId: 7 })),
    );
    expect(document.activeElement).toBe(roster);
    flush(() => fireEvent(roster, pointer("pointermove", 340, { pointerId: 7 })));
    expect(cssWidth(view, "--roster-width")).toBe("356px");
    expect(roster.getAttribute("aria-valuenow")).toBe("356");
    expect(stored()).toBeNull();
    expect(document.body.classList.contains("pane-resizer-sizing")).toBe(true);

    flush(() => fireEvent(roster, pointer("pointerup", 340, { pointerId: 7 })));
    expect(stored()).toEqual({ roster: 356 });
    expect(document.body.classList.contains("pane-resizer-sizing")).toBe(false);

    flush(() => fireEvent(panel, pointer("pointerdown", 1000)));
    flush(() => fireEvent(panel, pointer("pointermove", 900)));
    expect(cssWidth(view, "--panel-width")).toBe("420px");
    flush(() => fireEvent(panel, pointer("pointerup", 900)));
    expect(stored()).toEqual({ roster: 356, panel: 420 });
    expect(cssWidth(view, "--roster-width")).toBe("356px");
  });

  it("moves with the keyboard, honours Shift, and resets with Enter", () => {
    const { view } = renderShell({ viewport: 1440, panelOpen: true });
    const roster = handle(view, "roster");

    flush(() => fireEvent.keyDown(roster, { key: "ArrowRight", shiftKey: true }));
    expect(cssWidth(view, "--roster-width")).toBe("348px");
    flush(() => fireEvent.keyDown(roster, { key: "ArrowRight" }));
    expect(cssWidth(view, "--roster-width")).toBe("356px");
    flush(() => fireEvent.keyDown(roster, { key: "End" }));
    expect(cssWidth(view, "--roster-width")).toBe("460px");
    flush(() => fireEvent.keyDown(roster, { key: "Home" }));
    expect(cssWidth(view, "--roster-width")).toBe("88px");
    expect(roster.getAttribute("aria-valuemin")).toBe("88");
    expect(roster.getAttribute("aria-valuenow")).toBe("88");

    flush(() => fireEvent.keyDown(roster, { key: "Enter" }));
    expect(cssWidth(view, "--roster-width")).toBe("316px");
    expect(localStorage.getItem(PANE_WIDTH_STORAGE_KEY)).toBeNull();

    const panel = handle(view, "panel");
    flush(() => fireEvent.keyDown(panel, { key: "ArrowLeft" }));
    expect(cssWidth(view, "--panel-width")).toBe("328px");
    flush(() => fireEvent.keyDown(panel, { key: "ArrowRight" }));
    expect(cssWidth(view, "--panel-width")).toBe("320px");
  });

  it("forgets only the column it resets", () => {
    const { view } = renderShell({ viewport: 1440, panelOpen: true });
    flush(() => fireEvent.keyDown(handle(view, "panel"), { key: "End" }));
    flush(() => fireEvent.keyDown(handle(view, "roster"), { key: "ArrowRight" }));
    expect(stored()).toEqual({ panel: 560, roster: 320 });

    flush(() => fireEvent.dblClick(handle(view, "roster")));
    expect(cssWidth(view, "--roster-width")).toBe("316px");
    expect(cssWidth(view, "--panel-width")).toBe("560px");
    expect(stored()).toEqual({ panel: 560 });
  });

  it("cancels a drag with Escape without remembering it", () => {
    const { view } = renderShell({ viewport: 1440, panelOpen: true });
    const roster = handle(view, "roster");
    flush(() => fireEvent(roster, pointer("pointerdown", 300)));
    flush(() => fireEvent(roster, pointer("pointermove", 350)));
    expect(cssWidth(view, "--roster-width")).toBe("366px");

    flush(() => fireEvent.keyDown(roster, { key: "Escape" }));
    expect(cssWidth(view, "--roster-width")).toBe("316px");
    expect(document.body.classList.contains("pane-resizer-sizing")).toBe(false);
    expect(stored()).toBeNull();

    flush(() => fireEvent(roster, pointer("pointerup", 350)));
    expect(stored()).toBeNull();
  });

  it("fits the columns when the window narrows and restores their remembered widths", () => {
    const { view, setViewport } = renderShell({ viewport: 1600, panelOpen: true });
    flush(() => fireEvent.keyDown(handle(view, "roster"), { key: "End" }));
    flush(() => fireEvent.keyDown(handle(view, "panel"), { key: "End" }));
    expect(cssWidth(view, "--roster-width")).toBe("460px");
    expect(cssWidth(view, "--panel-width")).toBe("560px");

    flush(() => setViewport(1280));
    expect(cssWidth(view, "--roster-width")).toBe("460px");
    expect(cssWidth(view, "--panel-width")).toBe("340px");

    flush(() => setViewport(1600));
    expect(cssWidth(view, "--roster-width")).toBe("460px");
    expect(cssWidth(view, "--panel-width")).toBe("560px");
  });

  it("accounts for the Bot sidebar only while it is on screen", () => {
    const [panelOpen, setPanelOpen] = createSignal(false);
    const [viewport] = createSignal(1200);
    const view = render(() => (
      <Shell viewport={viewport()} panelOpen={panelOpen()} storage={localStorage} />
    ));
    flush();
    flush(() => fireEvent.keyDown(handle(view, "roster"), { key: "End" }));
    expect(cssWidth(view, "--roster-width")).toBe("460px");

    flush(() => setPanelOpen(true));
    flush();
    expect(handle(view, "panel")).toBeTruthy();
    expect(cssWidth(view, "--roster-width")).toBe("460px");
    expect(cssWidth(view, "--panel-width")).toBe("320px");

    flush(() => setPanelOpen(false));
    flush();
    expect(cssWidth(view, "--roster-width")).toBe("460px");
  });

  it("folds a dragged Roster past the pointer threshold and expands it back in place", () => {
    const { view } = renderShell({ viewport: 1440, panelOpen: true });
    const roster = handle(view, "roster");
    flush(() => fireEvent(roster, pointer("pointerdown", 316)));
    flush(() => fireEvent(roster, pointer("pointermove", 240)));
    expect(cssWidth(view, "--roster-width")).toBe("240px");
    flush(() => fireEvent(roster, pointer("pointermove", 209)));
    expect(cssWidth(view, "--roster-width")).toBe("88px");
    expect(roster.getAttribute("aria-valuetext")).toBe("88 pixels");
    flush(() => fireEvent(roster, pointer("pointermove", 219)));
    expect(cssWidth(view, "--roster-width")).toBe("88px");
    flush(() => fireEvent(roster, pointer("pointermove", 220)));
    expect(cssWidth(view, "--roster-width")).toBe("240px");
    flush(() => fireEvent(roster, pointer("pointermove", 209)));
    flush(() => fireEvent(roster, pointer("pointerup", 209)));
    expect(JSON.parse(localStorage.getItem(PANE_WIDTH_STORAGE_KEY) ?? "{}")).toEqual({
      rosterCollapsed: true,
    });
    flush(() => fireEvent.keyDown(roster, { key: "Enter" }));
    expect(cssWidth(view, "--roster-width")).toBe("316px");
  });

  it("cancels a Roster drag and restores its previous fold state", () => {
    const { view } = renderShell({ viewport: 1440, panelOpen: true });
    const roster = handle(view, "roster");
    flush(() => fireEvent(roster, pointer("pointerdown", 316)));
    flush(() => fireEvent(roster, pointer("pointermove", 209)));
    expect(cssWidth(view, "--roster-width")).toBe("88px");
    flush(() => fireEvent.keyDown(roster, { key: "Escape" }));
    expect(cssWidth(view, "--roster-width")).toBe("316px");
    expect(stored()).toBeNull();
  });

  it("closes a panel only after release below its dismiss request and lets the pointer withdraw", () => {
    const onClose = vi.fn();
    const { view } = renderShell({ viewport: 1440, panelOpen: true, onClose });
    const panel = handle(view, "panel");
    flush(() => fireEvent(panel, pointer("pointerdown", 1000)));
    flush(() => fireEvent(panel, pointer("pointermove", 1100)));
    expect(cssWidth(view, "--panel-width")).toBe("280px");
    expect(onClose).not.toHaveBeenCalled();
    flush(() => fireEvent(panel, pointer("pointermove", 1040)));
    expect(onClose).not.toHaveBeenCalled();
    flush(() => fireEvent(panel, pointer("pointermove", 1020)));
    flush(() => fireEvent(panel, pointer("pointerup", 1020)));
    expect(cssWidth(view, "--panel-width")).toBe("300px");
    expect(stored()).toEqual({ panel: 300 });

    flush(() => fireEvent(panel, pointer("pointerdown", 1000)));
    flush(() => fireEvent(panel, pointer("pointermove", 1100)));
    flush(() => fireEvent(panel, pointer("pointerup", 1100)));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(stored()).toEqual({ panel: 300 });
  });

  it("closes a panel from the keyboard at its minimum width", () => {
    const onClose = vi.fn();
    const { view } = renderShell({ viewport: 1440, panelOpen: true, onClose });
    const panel = handle(view, "panel");
    flush(() => fireEvent.keyDown(panel, { key: "Home" }));
    expect(cssWidth(view, "--panel-width")).toBe("280px");
    expect(onClose).not.toHaveBeenCalled();
    flush(() => fireEvent.keyDown(panel, { key: "ArrowRight" }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
