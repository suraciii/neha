import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { Computer } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import NewBotForm from "./NewBotForm";

function computerOf(overrides: Partial<Computer> = {}): Computer {
  return {
    id: "p1",
    owner: "u1",
    kind: "local",
    online: true,
    workspace: "/work",
    name: "Workstation",
    sharing: "shared",
    space: false,
    screen: false,
    app_control: false,
    permissions: [],
    asleep: false,
    starting: false,
    supports_grants: true,
    supports_full_access: true,
    supports_cwd: true,
    path_style: "posix",
    ...overrides,
  };
}

const localOne = computerOf({ id: "p1", name: "Laptop" });
const hostedDefault = computerOf({
  id: "p5",
  kind: "hosted",
  name: "Space Computer",
  space: true,
});

function renderForm(
  computers: Computer[] | (() => Computer[]),
  options: { defaultPersonalModelLabel?: string } = {},
) {
  const list = typeof computers === "function" ? computers : () => computers;
  return render(() => (
    <NewBotForm
      computers={list()}
      defaultPersonalModelLabel={options.defaultPersonalModelLabel}
      onCreate={async () => null}
      onCancel={() => {}}
      onCreated={() => {}}
    />
  ));
}

function computerSelect(): HTMLSelectElement {
  const select = document.querySelector<HTMLSelectElement>('select[name="bot_computer"]');
  if (!select) throw new Error("no Computer select");
  return select;
}

beforeEach(() => setLocale("en-US"));
afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  Reflect.deleteProperty(window, "nehaDesktop");
});

describe("NewBotForm Computer choice", () => {
  it("lists the Space's default Local Computer only as the default choice", () => {
    const defaultLocal = computerOf({
      id: "p9",
      name: "This Mac",
      kind: "local",
      space: true,
    });
    renderForm([defaultLocal, localOne]);
    const select = computerSelect();
    const values = [...select.options].map((option) => option.value);
    expect(values).toEqual(["", "p1"]);
    expect(values.filter((value) => value === "p9")).toEqual([]);

    // Picking another owned Local Computer works and offers no per-Bot folder.
    flush(() => fireEvent.change(select, { target: { value: "p1" } }));
    expect(select.value).toBe("p1");
    expect(document.querySelector('input[name="bot_working_dir"]')).toBeNull();
    expect(document.querySelector('input[name="computer_workspace"]')).toBeNull();
  });
});

describe("NewBotForm offline Computer hint", () => {
  const offlineHintText = "An offline or unreachable Computer cannot take a new Bot yet.";

  it("renders the offline hint inside the Computer field and describes the select by it", () => {
    renderForm([computerOf({ id: "p1", name: "Laptop", online: false }), hostedDefault]);
    const select = computerSelect();
    const field = select.closest(".field");
    expect(field).not.toBeNull();
    const hint = field?.querySelector<HTMLElement>(".field__hint") ?? null;
    expect(hint?.textContent).toBe(offlineHintText);
    expect(hint?.id).toBeTruthy();
    expect(select.getAttribute("aria-describedby")).toBe(hint?.id);
    expect(document.getElementById(select.getAttribute("aria-describedby") ?? "")).toBe(hint);
  });

  it("associates the offline hint when a Computer goes offline and removes it when online", () => {
    const online = computerOf({ id: "p1", name: "Laptop", online: true });
    const offline = computerOf({ id: "p1", name: "Laptop", online: false });
    const [computers, setComputers] = createSignal<Computer[]>([hostedDefault]);
    renderForm(computers);
    expect(document.querySelector('select[name="bot_computer"]')).toBeNull();

    flush(() => setComputers([offline, hostedDefault]));
    const offlineSelect = computerSelect();
    const hint =
      offlineSelect.closest(".field")?.querySelector<HTMLElement>(".field__hint") ?? null;
    expect(hint?.textContent).toBe(offlineHintText);
    const hintId = hint?.id ?? "";
    expect(hintId).not.toBe("");
    expect(offlineSelect.getAttribute("aria-describedby")).toBe(hintId);

    flush(() => setComputers([online, hostedDefault]));
    const onlineSelect = computerSelect();
    expect(onlineSelect.hasAttribute("aria-describedby")).toBe(false);
    expect(onlineSelect.closest(".field")?.querySelector(".field__hint")).toBeNull();
    expect(document.getElementById(hintId)).toBeNull();
  });
});

describe("NewBotForm Personal Model note", () => {
  it("names the Personal Model a new Bot binds to when the Space has no default", () => {
    renderForm([hostedDefault], { defaultPersonalModelLabel: "Nova · Personal" });
    const note = document.querySelector<HTMLElement>(".create-bot__model-note");
    expect(note?.textContent).toBe(
      "Uses your Personal Model Nova · Personal (no Space default; you can change it later)",
    );
    expect(note?.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-cpu");
  });

  it("leaves the form unchanged when the Space has a default Model", () => {
    renderForm([hostedDefault]);
    expect(document.querySelector(".create-bot__model-note")).toBeNull();
  });
});
