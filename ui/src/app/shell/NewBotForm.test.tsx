import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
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
const localTwo = computerOf({ id: "p2", name: "Studio" });
const hostedDefault = computerOf({
  id: "p5",
  kind: "hosted",
  name: "Space Computer",
  space: true,
});

function renderForm(computers: Computer[] | (() => Computer[])) {
  const list = typeof computers === "function" ? computers : () => computers;
  return render(() => (
    <NewBotForm
      computers={list()}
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

function folderInput(): HTMLInputElement | null {
  return document.querySelector<HTMLInputElement>('input[name="bot_working_dir"]');
}

function chooseFolderButton(): HTMLButtonElement | null {
  return (
    [...document.querySelectorAll<HTMLButtonElement>(".roster-create button")].find(
      (button) => button.textContent?.trim() === "Choose folder…",
    ) ?? null
  );
}

beforeEach(() => setLocale("en-US"));
afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  Reflect.deleteProperty(window, "nehaDesktop");
});

describe("NewBotForm working folder", () => {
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

    // Picking the other Local Computer still works and shows its folder field.
    flush(() => fireEvent.change(select, { target: { value: "p1" } }));
    expect(folderInput()).not.toBeNull();
  });

  it("shows the picker only for this machine's paired Local Computer", async () => {
    const localComputerId = vi.fn(async (candidate?: string) => (candidate === "p1" ? "p1" : null));
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: {
        openSpaces: () => {},
        localComputerId,
        pickLocalFolder: async () => "/picked/folder",
      },
    });
    renderForm([localOne, localTwo, hostedDefault]);
    const select = computerSelect();
    expect(folderInput()).toBeNull();

    flush(() => fireEvent.change(select, { target: { value: "p1" } }));
    await waitFor(() => expect(folderInput()).toBeTruthy());
    const choose = await waitFor(() => {
      const found = chooseFolderButton();
      if (!found) throw new Error("no folder picker");
      return found;
    });
    flush(() => fireEvent.click(choose));
    await waitFor(() => expect(folderInput()?.value).toBe("/picked/folder"));

    // Another owned Local Computer keeps a typed folder but drops the picker,
    // and moving the target clears the previous Computer's path.
    flush(() => fireEvent.change(select, { target: { value: "p2" } }));
    await waitFor(() => expect(folderInput()?.value).toBe(""));
    await waitFor(() => expect(localComputerId).toHaveBeenCalledWith("p2"));
    expect(chooseFolderButton()).toBeNull();
    const input = folderInput();
    if (!input) throw new Error("no working folder field");
    flush(() => fireEvent.input(input, { target: { value: "/typed/path" } }));
    expect(input.value).toBe("/typed/path");
    expect(chooseFolderButton()).toBeNull();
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
