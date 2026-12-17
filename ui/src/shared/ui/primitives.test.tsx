import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { closeShortcutLayer, shortcutLayerCount } from "@/shared/lib/shortcuts";
import ActionMenu from "@/shared/ui/ActionMenu";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import DialogShell from "@/shared/ui/DialogShell";
import { Field, Input } from "@/shared/ui/Field";
import IconButton from "@/shared/ui/IconButton";
import Popover from "@/shared/ui/Popover";
import Radio from "@/shared/ui/Radio";
import SearchInput from "@/shared/ui/SearchInput";
import Switch from "@/shared/ui/Switch";
import TabBar from "@/shared/ui/TabBar";
import { element } from "@/test/view";

afterEach(() => {
  document.body.replaceChildren();
});

function rect(width: number, height: number, top: number, left: number): DOMRect {
  return {
    width,
    height,
    top,
    left,
    right: left + width,
    bottom: top + height,
    x: left,
    y: top,
    toJSON: () => ({}),
  } as DOMRect;
}

describe("the button primitives", () => {
  it("renders the variant, size, and a link without an underline", () => {
    const view = render(() => (
      <Button variant="primary" size="sm">
        Save
      </Button>
    ));
    const primary = element(view, "button");
    expect(primary.className).toContain("btn--primary");
    expect(primary.className).toContain("btn--sm");
    expect(primary.textContent).toBe("Save");

    const link = render(() => (
      <Button variant="quiet" href="/settings">
        Settings
      </Button>
    ));
    const anchor = element(link, "a");
    expect(anchor.getAttribute("href")).toBe("/settings");
    expect(anchor.className).toContain("btn--quiet");

    const soft = render(() => (
      <Button variant="soft" size="sm" data-browse-action="add">
        Add
      </Button>
    ));
    const softBtn = element(soft, "button");
    expect(softBtn.className).toContain("btn--soft");
    expect(softBtn.getAttribute("data-browse-action")).toBe("add");
  });

  it("labels an icon-only control for a reader", () => {
    const onClick = vi.fn();
    const view = render(() => (
      <IconButton
        icon="more"
        label="More actions for Design"
        size="sm"
        tone="danger"
        onClick={onClick}
      />
    ));
    const control = element(view, "button");
    expect(control.getAttribute("aria-label")).toBe("More actions for Design");
    expect(control.className).toContain("icon-btn");
    expect(control.className).toContain("icon-btn--sm");
    expect(control.className).toContain("icon-btn--danger");
    fireEvent.click(control);
    expect(onClick).toHaveBeenCalledTimes(1);
  });

  it("renders ActionMenu with the quiet icon-btn trigger by default", () => {
    const view = render(() => (
      <ActionMenu
        label="More actions for Alpha"
        items={[{ label: "Rename", onSelect: () => undefined }]}
      />
    ));
    const trigger = element(view, 'button[aria-label="More actions for Alpha"]');
    expect(trigger.className).toContain("icon-btn");
    expect(trigger.className).not.toContain("btn--quiet");
  });
});

describe("the dialog shell", () => {
  it("puts Cancel before the primary action and closes on Escape", () => {
    const onClose = vi.fn();
    const cancel = vi.fn();
    const confirm = vi.fn();
    const before = shortcutLayerCount();
    render(() => (
      <DialogShell
        title="Create a Group"
        closeLabel="Close"
        size="md"
        onClose={onClose}
        footer={{
          cancel: { label: "Cancel", onClick: cancel },
          confirm: { label: "Create Group", onClick: confirm },
        }}
      >
        <p>Body</p>
      </DialogShell>
    ));
    const foot = document.querySelector<HTMLElement>(".dialog__foot");
    if (!foot) throw new Error("no dialog foot");
    const labels = [...foot.querySelectorAll("button")].map((one) => one.textContent);
    expect(labels).toEqual(["Cancel", "Create Group"]);
    expect(document.querySelector(".dialog")?.className).toContain("dialog--md");

    // Escape closes the top shortcut layer, which the dialog registered.
    expect(shortcutLayerCount()).toBe(before + 1);
    closeShortcutLayer();
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("expands an expandable dialog without changing its role or labels", () => {
    const onClose = vi.fn();
    const view = render(() => (
      <DialogShell
        title="Inspect"
        closeLabel="Close"
        expandable
        expandLabel="Expand dialog"
        collapseLabel="Collapse dialog"
        onClose={onClose}
      >
        <p>Body</p>
      </DialogShell>
    ));
    const dialog = document.querySelector<HTMLElement>(".dialog");
    if (!dialog) throw new Error("no dialog");
    const toggle = document.querySelector<HTMLButtonElement>(".dialog__expand");
    if (!toggle) throw new Error("no expand control");
    expect(dialog.getAttribute("role")).toBe("dialog");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(toggle.getAttribute("aria-label")).toBe("Expand dialog");
    expect(dialog.className).not.toContain("dialog--expanded");

    flush(() => fireEvent.click(toggle));
    expect(dialog.className).toContain("dialog--expanded");
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(toggle.getAttribute("aria-label")).toBe("Collapse dialog");
    // Expanding changes the geometry class only: the dialog role stays put.
    expect(dialog.getAttribute("role")).toBe("dialog");

    // A close request drops the expansion even while the shell stays mounted.
    const closeButton = document.querySelector<HTMLButtonElement>(".dialog__close");
    if (!closeButton) throw new Error("no close control");
    flush(() => fireEvent.click(closeButton));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(dialog.className).not.toContain("dialog--expanded");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");

    flush(() => fireEvent.click(toggle));
    expect(dialog.className).toContain("dialog--expanded");
    flush(() => fireEvent.click(toggle));
    expect(dialog.className).not.toContain("dialog--expanded");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    view.unmount();
  });

  it("omits the expand control unless asked and reopens collapsed", () => {
    const plain = render(() => (
      <DialogShell title="Plain" closeLabel="Close" onClose={() => undefined}>
        <p>Body</p>
      </DialogShell>
    ));
    expect(document.querySelector(".dialog__expand")).toBeNull();
    plain.unmount();

    const first = render(() => (
      <DialogShell title="Inspect" closeLabel="Close" expandable onClose={() => undefined}>
        <p>Body</p>
      </DialogShell>
    ));
    const toggle = document.querySelector<HTMLButtonElement>(".dialog__expand");
    if (!toggle) throw new Error("no expand control");
    // Neutral fallbacks stand in when a caller passes no labels.
    expect(toggle.getAttribute("aria-label")).toBe("Expand dialog");
    flush(() => fireEvent.click(toggle));
    expect(document.querySelector(".dialog")?.className).toContain("dialog--expanded");
    first.unmount();

    render(() => (
      <DialogShell title="Inspect" closeLabel="Close" expandable onClose={() => undefined}>
        <p>Body</p>
      </DialogShell>
    ));
    expect(document.querySelector(".dialog__expand")?.getAttribute("aria-expanded")).toBe("false");
    expect(document.querySelector(".dialog")?.className).not.toContain("dialog--expanded");
  });
});

describe("the dialog shell's focus", () => {
  it("takes the keyboard inside the dialog and gives it back to the opener", async () => {
    const opener = document.createElement("button");
    opener.textContent = "Open";
    document.body.append(opener);
    opener.focus();
    const view = render(() => (
      <DialogShell title="Focus" closeLabel="Close" onClose={() => undefined}>
        <p>Body</p>
      </DialogShell>
    ));
    await new Promise((resolve) => setTimeout(resolve, 10));
    const dialog = document.querySelector<HTMLElement>(".dialog");
    if (!dialog) throw new Error("no dialog");
    expect(dialog.contains(document.activeElement)).toBe(true);
    view.unmount();
    expect(document.activeElement).toBe(opener);
  });
});

describe("the dialog shell's Escape layer", () => {
  it("refuses Escape while busy without letting the next press fall through", () => {
    const onClose = vi.fn();
    const [busy, setBusy] = createSignal(true);
    render(() => (
      <DialogShell title="Create" closeLabel="Close" onClose={onClose} busy={busy()}>
        <p>Body</p>
      </DialogShell>
    ));
    const before = shortcutLayerCount();
    closeShortcutLayer();
    expect(onClose).not.toHaveBeenCalled();
    // The refusal put the dialog back on top, so the layer count is intact.
    expect(shortcutLayerCount()).toBe(before);
    setBusy(false);
    flush();
    closeShortcutLayer();
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});

describe("the popover", () => {
  it("flips above the anchor when the space below is tight", async () => {
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1440 });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      return this.className.includes("popover") ? rect(100, 120, 0, 0) : rect(40, 32, 700, 600);
    });
    const anchor = document.createElement("button");
    document.body.append(anchor);
    render(() => (
      <Popover anchor={anchor} open={true} onClose={() => undefined}>
        <p>Menu</p>
      </Popover>
    ));
    await new Promise((resolve) => setTimeout(resolve, 30));
    const panel = document.querySelector<HTMLElement>(".popover");
    if (!panel) throw new Error("no popover");
    // 700 - 6 - 120 = 574: the panel sits above the anchor.
    expect(Number.parseFloat(panel.style.top)).toBe(574);
    vi.restoreAllMocks();
  });

  it("clamps inside the viewport and narrows to the phone width", async () => {
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 390 });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      return this.className.includes("popover") ? rect(300, 100, 0, 0) : rect(40, 32, 100, 4);
    });
    const anchor = document.createElement("button");
    document.body.append(anchor);
    render(() => (
      <Popover anchor={anchor} open={true} onClose={() => undefined}>
        <p>Menu</p>
      </Popover>
    ));
    await new Promise((resolve) => setTimeout(resolve, 30));
    const panel = document.querySelector<HTMLElement>(".popover");
    if (!panel) throw new Error("no popover");
    expect(panel.style.left).toBe("12px");
    expect(panel.style.maxWidth).toBe("366px");
    vi.restoreAllMocks();
  });

  it("keeps a caller's minimum width inside a 320px viewport", async () => {
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 320 });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      return this.className.includes("popover") ? rect(296, 100, 0, 0) : rect(40, 32, 700, 600);
    });
    const anchor = document.createElement("button");
    document.body.append(anchor);
    render(() => (
      <Popover anchor={anchor} open={true} minWidth={320} maxWidth={420} onClose={() => undefined}>
        <p>Menu</p>
      </Popover>
    ));
    // 320 - 12 - 12 = 296: the caller's minimum yields to the viewport gutter
    // rather than spilling past the right edge.
    await waitFor(() => {
      const panel = document.querySelector<HTMLElement>(".popover");
      if (!panel) throw new Error("no popover");
      expect(panel.style.minWidth).toBe("296px");
      expect(panel.style.maxWidth).toBe("296px");
      expect(Number.parseFloat(panel.style.minWidth)).toBeLessThanOrEqual(320 - 24);
    });
    vi.restoreAllMocks();
  });
});

describe("the unified input, choice, status, and tab primitives", () => {
  it("SearchInput clears on button click and Escape, and focuses the field", () => {
    const [query, setQuery] = createSignal("hello");
    const view = render(() => (
      <SearchInput
        value={query()}
        onInput={setQuery}
        placeholder="Search"
        clearLabel="Clear search"
        shortcut="/"
      />
    ));
    const input = element<HTMLInputElement>(view, 'input[type="search"]');
    const clear = element<HTMLButtonElement>(view, ".search-input__clear");
    expect(clear.getAttribute("aria-label")).toBe("Clear search");
    flush(() => fireEvent.click(clear));
    expect(query()).toBe("");
    expect(document.activeElement).toBe(input);
    expect(view.container.querySelector(".search-input__shortcut")?.textContent).toBe("/");

    setQuery("again");
    flush();
    flush(() => fireEvent.keyDown(input, { key: "Escape" }));
    expect(query()).toBe("");
  });

  it("renders Checkbox, Radio, and Switch with accessible semantics", () => {
    const onCheck = vi.fn();
    const onRadio = vi.fn();
    const onSwitch = vi.fn();
    const view = render(() => (
      <div>
        <Checkbox checked={false} onChange={onCheck}>
          Keep awake
        </Checkbox>
        <Radio name="mode" value="steer" checked={true} onChange={onRadio}>
          Steer
        </Radio>
        <Switch checked={true} ariaLabel="Enable plugin" onChange={onSwitch} />
      </div>
    ));
    const checkbox = element<HTMLInputElement>(view, 'input[type="checkbox"]:not([role="switch"])');
    fireEvent.click(checkbox);
    expect(onCheck).toHaveBeenCalledWith(true);

    const radio = element<HTMLInputElement>(view, 'input[type="radio"]');
    expect(radio.checked).toBe(true);

    const toggle = element<HTMLInputElement>(view, 'input[role="switch"]');
    expect(toggle.checked).toBe(true);
    fireEvent.click(toggle);
    expect(onSwitch).toHaveBeenCalledWith(false);
  });

  it("renders Badge, Banner roles/retry, and TabBar tablist", () => {
    const onRetry = vi.fn();
    const onTab = vi.fn();
    const view = render(() => (
      <div>
        <Badge tone="subtle">Synced</Badge>
        <Banner tone="error" retryLabel="Retry" onRetry={onRetry}>
          Load failed
        </Banner>
        <Banner tone="success">Saved</Banner>
        <TabBar label="Sections">
          <button
            class="tab-pill"
            type="button"
            role="tab"
            aria-selected="true"
            onClick={() => onTab("a")}
          >
            Alpha
          </button>
          <button
            class="tab-pill"
            type="button"
            role="tab"
            aria-selected="false"
            onClick={() => onTab("b")}
          >
            Beta
          </button>
        </TabBar>
      </div>
    ));
    expect(element(view, ".badge--subtle").textContent).toBe("Synced");
    const err = element(view, ".banner--error");
    expect(err.getAttribute("role")).toBe("alert");
    fireEvent.click(element(view, ".banner__retry"));
    expect(onRetry).toHaveBeenCalledTimes(1);
    expect(element(view, ".banner--success").getAttribute("role")).toBe("status");

    const tablist = element(view, '[role="tablist"]');
    expect(tablist.tagName).toBe("DIV");
    fireEvent.click(element(view, 'button[role="tab"][aria-selected="false"]'));
    expect(onTab).toHaveBeenCalledWith("b");
  });
});

describe("the patched primitive contracts", () => {
  it("links a Field's label and messages to its control without explicit ids", () => {
    const view = render(() => (
      <Field label="Display name" hint="Shown to others." error="Enter a name.">
        <Input />
      </Field>
    ));
    const input = element<HTMLInputElement>(view, "input");
    const label = element(view, ".field__label");
    const hint = element(view, ".field__hint");
    const error = element(view, ".field__error");
    expect(label.tagName).toBe("LABEL");
    expect(label.getAttribute("for")).toBe(input.id);
    expect(input.id).not.toBe("");
    expect(hint.compareDocumentPosition(error) & Node.DOCUMENT_POSITION_FOLLOWING).toBe(
      Node.DOCUMENT_POSITION_FOLLOWING,
    );
    expect(input.getAttribute("aria-describedby")).toBe(`${hint.id} ${error.id}`);
    expect(input.getAttribute("aria-invalid")).toBe("true");
  });

  it("adds the link button and the accent badge tone beside the existing defaults", () => {
    const view = render(() => (
      <div>
        <Button variant="link" loading>
          Open
        </Button>
        <Badge tone="accent" dot count={2}>
          Active
        </Badge>
      </div>
    ));
    const link = element<HTMLButtonElement>(view, "button.btn--link");
    expect(link.getAttribute("aria-busy")).toBe("true");
    expect(link.disabled).toBe(true);
    expect(link.querySelector(".spinner")).toBeTruthy();
    const badge = element(view, ".badge--accent");
    expect(badge.querySelector(".badge__dot")).toBeTruthy();
    expect(badge.querySelector(".badge__count")?.textContent).toBe("2");
  });
});
