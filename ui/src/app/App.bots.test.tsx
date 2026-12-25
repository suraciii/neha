import { cleanup, fireEvent, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ProtocolError } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import { drain, element, mobile, openBotPanel, openBotTab, renderApp, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

type View = ReturnType<typeof renderApp>;

useView();

// The create form rolls a fresh d20. Pinning randomness makes the picture in
// the payload and the preview's value deterministic without testing Math.random.
beforeEach(() => {
  vi.spyOn(Math, "random").mockReturnValue(0.01);
});

afterEach(() => {
  vi.restoreAllMocks();
});

// The roster's New Bot form is a dialog in the document at every viewport, so
// tests read it through the dialog root.
function formRoot(): ParentNode {
  return document.querySelector(".dialog.roster-create") ?? document;
}
const doc = (): View => ({ container: formRoot() as HTMLElement }) as View;

// An item of the roster's New menu, which the plus opens, by what it says.
function newItem(view: View, text: string): HTMLButtonElement | null {
  return (
    Array.from(view.baseElement.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')).find(
      (known) => known.textContent?.trim() === text,
    ) ?? null
  );
}

// Opens the roster's New menu, which the plus opens in place of a New Bot row.
function openNewMenu(view: View): void {
  const plus = pressed(view, "New");
  if (plus.getAttribute("aria-expanded") === "true") return;
  flush(() => fireEvent.click(plus));
}

// Starts a Bot from the New menu's New Bot item.
function chooseNewBot(view: View): void {
  openNewMenu(view);
  const item = newItem(view, "New Bot");
  if (!item) throw new Error("no New Bot item in the New menu");
  flush(() => fireEvent.click(item));
}

// The button the test names, by what it says, or none when the page holds none.
// A phone sheet renders into the document, so the whole page is searched.
function button(_view: View, text: string): HTMLButtonElement | null {
  return (
    Array.from(formRoot().querySelectorAll<HTMLButtonElement>("button")).find(
      (known) => (known.getAttribute("aria-label") ?? known.textContent?.trim()) === text,
    ) ?? null
  );
}

// The button the test names, which has to be on the page.
function pressed(view: View, text: string): HTMLButtonElement {
  const found = button(view, text);
  if (!found) throw new Error(`no ${text} button in the view`);
  return found;
}

// Every command the client sent the Space under the name the test names, with
// the arguments as they arrived.
function frames(name: string) {
  return space.frames.filter((frame) => frame.name === name);
}

// Puts the text the test names into the field of the same name.
function type(_view: View, name: string, text: string) {
  flush();
  fireEvent.input(element<HTMLInputElement>(doc(), `[name="${name}"]`), {
    target: { value: text },
  });
  flush();
}

// Waits until the form's submit answers to the name that was typed.
async function readyToCreate(view: View) {
  await waitFor(() => expect(pressed(view, "Create Bot").disabled).toBe(false));
}

// The picture page replaces the form until Done or Close, including on a phone.
async function openPicture(view: View) {
  flush(() => fireEvent.click(pressed(view, "Change picture")));
  await waitFor(() => expect(document.querySelector("[data-avatar-series]")).toBeTruthy());
}

function pickPictureOption(selector: string) {
  const option = document.querySelector<HTMLButtonElement>(selector);
  if (!option) throw new Error(`no picture option ${selector}`);
  flush(() => fireEvent.click(option));
}

async function acceptPicture(view: View) {
  flush(() => fireEvent.click(pressed(view, "Done")));
  await readyToCreate(view);
  return element<HTMLElement>(doc(), ".create-bot__preview .bav");
}

// Opens the client on its roster, which is where a Bot is made. The roster is
// the home screen, so nothing has to be selected first.
async function openBotsList(): Promise<View> {
  const view = renderApp();
  await waitFor(() => expect(element(view, ".roster")).toBeTruthy());
  // The boot's own reads are still in flight when the roster opens, so wait for
  // the Chat it opens to be read: a create that follows is then the newest word
  // about which Chat is on screen. A Space with no Bot opens no Chat, and a
  // phone starts on its roster rather than in one.
  if (space.chats.length > 0 && !window.matchMedia("(max-width: 900px)").matches) {
    await waitFor(() => expect(space.asked).toContain("bot_show"));
  }
  return view;
}

// Opens the naming form, with the name the test gives it. The form reads the
// Computers a new Bot may work on as it opens, so a test waits for that read.
async function openNewBot(view: View, name = "Nova") {
  const reads = space.asked.filter((asked) => asked === "computer_list").length;
  chooseNewBot(view);
  await waitFor(() =>
    expect(space.asked.filter((asked) => asked === "computer_list").length).toBeGreaterThan(reads),
  );
  if (name !== "") {
    type(view, "bot_name", name);
    await readyToCreate(view);
  }
}

async function computerMenu(view: View) {
  const trigger = await waitFor(() =>
    element<HTMLButtonElement>(doc(), 'button[name="bot_computer"]'),
  );
  flush(() => fireEvent.click(trigger));
  return within(await within(view.baseElement).findByRole("menu"));
}

describe("App bots", () => {
  it("closes the desktop New Bot dialog with Escape and returns focus to the plus", async () => {
    const view = await openBotsList();
    await openNewBot(view, "");
    await waitFor(() =>
      expect(document.activeElement).toBe(document.querySelector('[name="bot_name"]')),
    );
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(document.querySelector(".roster-create")).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.container.querySelector(".roster__new")),
    );
  });

  it("offers a new Bot when the list holds none", async () => {
    // A Space with no Bot is where a Bot is needed most, so the action that
    // makes one is on the list that has nothing in it yet.
    space.chats = [];
    const view = await openBotsList();

    expect(element(view, ".empty-state__title").textContent).toBe("No Bots yet");
    // The `+` shows no word, so its accessible name is what a reader hears,
    // and New Bot is an item of the menu it opens.
    expect(pressed(view, "New").getAttribute("aria-label")).toBe("New");
    openNewMenu(view);
    expect(newItem(view, "New Bot")?.textContent?.trim()).toBe("New Bot");

    // The dialog covers the list without replacing it, and asks for the name alone.
    await openNewBot(view, "");
    expect(element(doc(), '[name="bot_name"]')).toBeTruthy();
    expect(element(view, ".empty-state__title").textContent).toBe("No Bots yet");
    // A name that is not there yet sends nothing, and the form says why when
    // the enabled action is pressed.
    expect(pressed(view, "Create Bot").disabled).toBe(false);
  });

  it("creates a Bot bound to a usable Personal Model when the Space has no default", async () => {
    // A Member may run a private Bot on a Personal Model even when the Space
    // has no shared default, so the new Bot binds to that Model at once.
    space.providers = [
      {
        id: "v-personal",
        protocol: "chat_completions",
        base_url: "https://personal.example/v1",
        vendor: "openai",
        enabled: true,
        scope: "personal",
      },
    ];
    space.models = [
      {
        id: "m-plain",
        provider: "v-personal",
        name: "plain",
        context_limit: 128_000,
        max_output: 8_192,
        reads_images: false,
        thinks: false,
        tools: false,
        thinking: null,
        thinking_levels: [],
        is_default: false,
        scope: "personal",
      },
      {
        id: "m-personal",
        provider: "v-personal",
        name: "atlas",
        context_limit: 128_000,
        max_output: 8_192,
        reads_images: false,
        thinks: false,
        tools: true,
        thinking: null,
        thinking_levels: [],
        is_default: false,
        scope: "personal",
      },
    ];
    space.chats = [];
    const view = await openBotsList();

    openNewMenu(view);
    expect(newItem(view, "New Bot")).toBeTruthy();
    await openNewBot(view);
    flush(() => fireEvent.click(pressed(view, "Create Bot")));
    await waitFor(() => expect(frames("bot_create")).toHaveLength(1));
    expect(frames("bot_create")[0]?.args).toMatchObject({
      name: "Nova",
      model: "m-personal",
      picture: { engine: "gummy", material: "raspberry" },
    });
  });

  it("makes no Bot where the Space has no default Model", async () => {
    // A Bot that follows the Space's default has nothing to run with while the
    // Space holds no default, so the client offers no way to make one.
    space.models = [];
    space.chats = [];
    const view = await openBotsList();

    expect(element(view, ".empty-state__title")).toBeTruthy();
    openNewMenu(view);
    expect(newItem(view, "New Bot")).toBeNull();
    await drain();
    expect(frames("bot_create")).toHaveLength(0);
  });

  it("creates a Bot from the Bots list and opens its Chat", async () => {
    // A Bot is made where the User works, and the Chat the Space opened with it
    // is the one that opens, so the new Bot is usable the moment it exists.
    const view = await openBotsList();
    openNewMenu(view);
    expect(newItem(view, "New Bot")).toBeTruthy();

    await openNewBot(view);
    const reads = space.asked.filter((asked) => asked === "bot_list").length;
    flush(() => fireEvent.click(pressed(view, "Create Bot")));

    // The Bot is asked for by its name and its rolled picture: a Bot that
    // names no Computer starts on its owner's Space Computer.
    await waitFor(() => expect(frames("bot_create")).toHaveLength(1));
    expect(frames("bot_create")[0]?.args).toMatchObject({
      name: "Nova",
      picture: { engine: "gummy", material: "raspberry" },
    });
    expect(frames("bot_create")[0]?.args).not.toHaveProperty("instructions");
    expect(space.creates[0]).toMatchObject({ name: "Nova" });
    // The Space records the create as its own events, and the client reads the
    // workspace again for each of them.
    await waitFor(() =>
      expect(space.asked.filter((asked) => asked === "bot_list").length).toBeGreaterThanOrEqual(
        reads + 2,
      ),
    );

    // The Chat the answer names is the one on screen, under the new Bot's name.
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Nova"));
    expect(space.asked).toContain("chat_read");

    // The form is gone, and the roster the create was asked from holds the new
    // Bot alongside the one it had.
    await waitFor(() => expect(document.querySelector('[name="bot_name"]')).toBeNull());
    const names = () =>
      Array.from(view.container.querySelectorAll(".roster__name")).map((row) => row.textContent);
    await waitFor(() => expect(names()).toEqual(["Nova", "Scout"]));
    await drain();
  });

  it("creates a Bot with optional instructions", async () => {
    const view = await openBotsList();
    await openNewBot(view);
    const instructions = within(view.baseElement).getByRole("button", { name: /^Instructions/ });
    expect(instructions.getAttribute("aria-expanded")).toBe("false");
    flush(() => fireEvent.click(instructions));
    type(view, "bot_instructions", "Keep answers brief.\nUse one example.");
    flush(() => fireEvent.click(instructions));
    expect(instructions.getAttribute("aria-expanded")).toBe("false");
    flush(() => fireEvent.click(pressed(view, "Create Bot")));

    await waitFor(() => expect(frames("bot_create")).toHaveLength(1));
    expect(frames("bot_create")[0]?.args).toMatchObject({
      name: "Nova",
      instructions: "Keep answers brief.\nUse one example.",
    });
    expect(space.creates[0]).toMatchObject({
      name: "Nova",
      instructions: "Keep answers brief.\nUse one example.",
    });
  });

  it("creates a Bot with a one-line description", async () => {
    const view = await openBotsList();
    await openNewBot(view);
    type(view, "bot_description", " Drafts launch notes. ");
    flush(() => fireEvent.click(pressed(view, "Create Bot")));

    await waitFor(() => expect(frames("bot_create")).toHaveLength(1));
    expect(frames("bot_create")[0]?.args).toMatchObject({
      name: "Nova",
      description: "Drafts launch notes.",
    });
    expect(space.creates[0]).toMatchObject({
      name: "Nova",
      description: "Drafts launch notes.",
    });
  });

  it("saves and clears a Bot's description from its settings", async () => {
    const view = await openBotsList();
    await openBotPanel(view);
    // The pencil opens the identity editor the name and description share.
    flush(() => fireEvent.click(element(view, "[data-bot-identity-edit]")));
    const input = element<HTMLInputElement>(view, '[name="bot_description"]');
    flush(() => fireEvent.input(input, { target: { value: "Keeps the launch notes." } }));
    flush(() => fireEvent.blur(input));
    await waitFor(() =>
      expect(space.updates.at(-1)).toMatchObject({ description: "Keeps the launch notes." }),
    );
    expect(space.bot.description).toBe("Keeps the launch notes.");
    await waitFor(() =>
      expect(element<HTMLInputElement>(view, '[name="bot_description"]').value).toBe(
        "Keeps the launch notes.",
      ),
    );

    // An empty field clears the description the same way it clears nothing
    // else: the write names the clear rather than an empty string.
    await waitFor(() =>
      expect(element<HTMLInputElement>(view, '[name="bot_description"]').disabled).toBe(false),
    );
    const emptied = element<HTMLInputElement>(view, '[name="bot_description"]');
    flush(() => fireEvent.input(emptied, { target: { value: "" } }));
    flush(() => fireEvent.blur(emptied));
    await waitFor(() => expect(space.updates.at(-1)).toMatchObject({ clear_description: true }));
    expect(space.bot.description).toBeNull();
    await waitFor(() =>
      expect(element<HTMLInputElement>(view, '[name="bot_description"]').value).toBe(""),
    );
  });

  it("gives a new Bot a Local Computer the User picks", async () => {
    // A Bot may work on a Computer the User already paired, which is the one
    // they choose instead of the Space Computer.
    const view = await openBotsList();
    await openNewBot(view, "");
    const menu = await computerMenu(view);
    expect(
      menu.getByRole("menuitemradio", { name: /Default Computer/, checked: true }),
    ).toBeTruthy();
    flush(() => fireEvent.click(menu.getByRole("menuitemradio", { name: /Workstation/ })));
    type(view, "bot_name", "Nova");
    await readyToCreate(view);
    flush(() => fireEvent.click(pressed(view, "Create Bot")));

    // The Computer the User picked travels with the name, by its identifier.
    await waitFor(() => expect(frames("bot_create")).toHaveLength(1));
    expect(frames("bot_create")[0]?.args).toMatchObject({
      name: "Nova",
      computer: space.computer.id,
      picture: { engine: "gummy", material: "raspberry" },
    });
    // A Bot no longer takes a folder of its own: its folder lives in the
    // Computer's working directory.
    expect(frames("bot_create")[0]?.args).not.toHaveProperty("working_dir");
    expect(formRoot().querySelector('[name="bot_working_dir"]')).toBeNull();
    // The Bot's details panel says which Computer the Bot works on; the Chat
    // header no longer repeats it.
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Nova"));
    expect(view.container.querySelector(".chat__sub")).toBeNull();
    await openBotPanel(view);
    await openBotTab(view, "computer");
    expect(element(view, ".bot-panel .page__body").textContent).toContain("Local Computer");
  });

  it("offers no Computer where the User owns no Local one", async () => {
    // The form offers the Local Computers the User paired; a Space with none
    // leaves the new Bot on its default Space Computer.
    space.computer.kind = "hosted";
    space.otherComputer.kind = "hosted";
    const view = await openBotsList();
    await openNewBot(view, "");

    expect(document.querySelector('[name="bot_computer"]')).toBeNull();
    type(view, "bot_name", "Nova");
    await readyToCreate(view);
    flush(() => fireEvent.click(pressed(view, "Create Bot")));
    await waitFor(() => expect(frames("bot_create")).toHaveLength(1));
    expect(frames("bot_create")[0]?.args).toMatchObject({
      name: "Nova",
      picture: { engine: "gummy", material: "raspberry" },
    });
    expect(frames("bot_create")[0]?.args).not.toHaveProperty("computer");
  });

  it("names a Local Computer the Space names no workspace for", async () => {
    // Its name, not a path or internal identifier, matches Settings.
    space.computer.working_dir = "";
    const view = await openBotsList();
    await openNewBot(view, "");

    const menu = await computerMenu(view);
    const option = menu.getByRole("menuitemradio", { name: /Workstation.*Local Computer/ });
    expect(option).toHaveProperty("disabled", false);
  });

  it("offers a Computer that is offline without letting a Bot go to it", async () => {
    // A Computer that is offline is still the User's, so it stays in the list
    // where they can see it, but a Bot cannot work on it yet.
    space.computer.online = false;
    const view = await openBotsList();
    await openNewBot(view, "");

    const menu = await computerMenu(view);
    const option = menu.getByRole("menuitemradio", { name: /Workstation.*Offline/ });
    expect(option).toHaveProperty("disabled", true);
    flush(() => fireEvent.click(option));
    expect(
      menu.getByRole("menuitemradio", { name: /Default Computer/, checked: true }),
    ).toBeTruthy();
    flush(() => fireEvent.keyDown(option, { key: "Escape" }));
    // A name that is typed still makes a Bot, on the Space Computer the form
    // starts with.
    type(view, "bot_name", "Nova");
    await readyToCreate(view);
    flush(() => fireEvent.click(pressed(view, "Create Bot")));
    await waitFor(() => expect(frames("bot_create")).toHaveLength(1));
    expect(frames("bot_create")[0]?.args).toMatchObject({
      name: "Nova",
      picture: { engine: "gummy", material: "raspberry" },
    });
    expect(frames("bot_create")[0]?.args).not.toHaveProperty("computer");
  });

  it("tells two Computers apart when their identifiers begin alike", async () => {
    // The leading part of a time-ordered identifier is the time it was made, so
    // two machines paired within one window begin it alike.
    space.computer.id = "019a3f2c-1111-7aaa-8bbb-000000000001";
    space.otherComputer.id = "019a3f2c-2222-7aaa-8bbb-000000000002";
    space.computer.name = "Computer";
    space.otherComputer.name = "Computer";
    space.computer.working_dir = "";
    space.otherComputer.working_dir = "";
    space.otherComputer.online = true;
    const view = await openBotsList();
    await openNewBot(view, "");

    // Only a distinguishing tail shows. The value remains the full ID.
    const menu = await computerMenu(view);
    expect(menu.getByRole("menuitemradio", { name: /Computer · 0001/ })).toBeTruthy();
    const second = menu.getByRole("menuitemradio", { name: /Computer · 0002/ });
    expect(second.textContent).not.toContain(space.otherComputer.id);
    flush(() => fireEvent.click(second));
    type(view, "bot_name", "Nova");
    await readyToCreate(view);
    flush(() => fireEvent.click(pressed(view, "Create Bot")));
    await waitFor(() => expect(frames("bot_create")).toHaveLength(1));
    expect(frames("bot_create")[0]?.args).toMatchObject({
      name: "Nova",
      computer: space.otherComputer.id,
      picture: { engine: "gummy", material: "raspberry" },
    });
  });

  it("keeps a Bot it made when the lists cannot be read again", async () => {
    // The Bot is there once the Space has answered. What follows only reads the
    // lists, so a list that cannot be read is never a reason to make a second
    // one: the Bot stays on the screen, and a reload brings the lists back.
    const view = await openBotsList();
    space.refuse.bot_list = new ProtocolError("unavailable", "The Space cannot answer.");
    await openNewBot(view);
    flush(() => fireEvent.click(pressed(view, "Create Bot")));

    // The create was asked for once, and its own answer put the Bot on screen.
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Nova"));
    expect(frames("bot_create")).toHaveLength(1);
    expect(space.creates[0]).toMatchObject({ name: "Nova" });
    // The form is gone: there is nothing to submit again.
    await waitFor(() => expect(document.querySelector('[name="bot_name"]')).toBeNull());
    expect(document.querySelector(".roster-create")).toBeNull();

    // A reload reads the Space again, and the Bot is in it.
    space.refuse.bot_list = undefined;
    cleanup();
    const reloaded = renderApp();
    await waitFor(() =>
      expect(
        Array.from(reloaded.container.querySelectorAll(".roster__name")).map(
          (row) => row.textContent,
        ),
      ).toContain("Nova"),
    );
    await drain();
  });

  it("holds the form still while the create is on its way", async () => {
    // A create the Space has taken cannot be taken back, so the form waits: no
    // second submit, and no way out until the Space has answered.
    const view = await openBotsList();
    await openNewBot(view);
    space.holdCreates();
    flush(() => fireEvent.click(pressed(view, "Create Bot")));

    await waitFor(() => expect(space.asked).toContain("bot_create"));
    await waitFor(() => expect(pressed(view, "Close New Bot").disabled).toBe(true));
    expect(pressed(view, "Create Bot").disabled).toBe(true);
    // A way out that is not there does nothing.
    flush(() => fireEvent.click(pressed(view, "Close New Bot")));
    expect(element(doc(), '[name="bot_name"]')).toBeTruthy();

    space.releaseCreates();
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Nova"));
    expect(frames("bot_create")).toHaveLength(1);
  });

  it("sends nothing for a name that is not there", async () => {
    // An empty name is a Bot the Space would refuse, so the form holds its
    // submit still rather than asking for an answer it cannot have.
    const view = await openBotsList();

    await openNewBot(view, "");
    expect(pressed(view, "Create Bot").disabled).toBe(false);
    flush(() => fireEvent.click(pressed(view, "Create Bot")));
    await waitFor(() =>
      expect(element(doc(), ".field__error").textContent).toBe("Enter a name first."),
    );
    const input = element<HTMLInputElement>(doc(), '[name="bot_name"]');
    const described = input.getAttribute("aria-describedby");
    expect(document.activeElement).toBe(input);
    expect(input.getAttribute("aria-invalid")).toBe("true");
    expect(described).toBeTruthy();
    expect(document.getElementById(described ?? "")?.textContent).toBe("Enter a name first.");
    await drain();

    expect(frames("bot_create")).toHaveLength(0);
    expect(space.creates).toEqual([]);
    // The form stays, with nothing in it, so a name can still be typed.
    expect(element(doc(), '[name="bot_name"]')).toHaveProperty("value", "");
  });

  it("says what the Space said when it refuses the Bot", async () => {
    // A Bot needs a Model to work with, and a Space with none says so rather
    // than leaving the User to wonder what happened.
    space.refuse.bot_create = new ProtocolError("failed_precondition", "connect a Provider first");
    const view = await openBotsList();

    await openNewBot(view);
    flush(() => fireEvent.click(pressed(view, "Create Bot")));

    // The refusal is named where the Bot was asked for, and the name the User
    // typed is still there to fix.
    await waitFor(() => expect(space.asked).toContain("bot_create"));
    await waitFor(() => expect(element(view, '[role="alert"]')).toBeTruthy());
    expect(element(doc(), '[name="bot_name"]')).toHaveProperty("value", "Nova");
    expect(pressed(view, "Create Bot")).toBeTruthy();
    // No Chat opens for a Bot that is not there: the Chat behind the roster is
    // the one the User already had.
    expect(element(view, ".chat__name-text").textContent).toBe("Scout");
    expect(space.chats).toHaveLength(1);
  });

  it("names a refused value without the generic sentence", async () => {
    // The Space refused a value, not the command shape. The form says what the
    // Space said to fix; the shared invalid-argument sentence never reaches the
    // User, and the name-and-picture hint would point at the wrong field.
    space.refuse.bot_create = new ProtocolError(
      "invalid_argument",
      "the Bot name cannot contain control characters",
    );
    const view = await openBotsList();

    await openNewBot(view);
    flush(() => fireEvent.click(pressed(view, "Create Bot")));

    await waitFor(() =>
      expect(element(doc(), ".roster__form-error").textContent).toBe(
        "the Bot name cannot contain control characters",
      ),
    );
    expect(element(doc(), '[name="bot_name"]')).toHaveProperty("value", "Nova");
  });

  it("clears the form's own error when it is opened again", async () => {
    // A refusal belongs to the form that asked: opening the form again starts
    // clean, so a name that is not there is not met with the last one's answer.
    space.refuse.bot_create = new ProtocolError("failed_precondition", "connect a Provider first");
    const view = await openBotsList();

    await openNewBot(view);
    flush(() => fireEvent.click(pressed(view, "Create Bot")));
    await waitFor(() => expect(element(doc(), '.roster-create [role="alert"]')).toBeTruthy());

    flush(() => fireEvent.click(pressed(view, "Close New Bot")));
    const prompt = await within(view.baseElement).findByRole("alertdialog");
    flush(() => fireEvent.click(within(prompt).getByRole("button", { name: "Discard" })));
    await waitFor(() => expect(document.querySelector(".roster-create")).toBeNull());
    await openNewBot(view, "");

    expect(document.querySelector('.roster-create [role="alert"]')).toBeNull();
    expect(element(doc(), '[name="bot_name"]')).toHaveProperty("value", "");
    // And the form may ask again, which the Space now answers.
    space.refuse.bot_create = undefined;
    type(view, "bot_name", "Nova");
    await readyToCreate(view);
    flush(() => fireEvent.click(pressed(view, "Create Bot")));
    // The refusal was asked for once, and the answer that follows is the one the
    // Space gives now.
    await waitFor(() => expect(frames("bot_create")).toHaveLength(2));
    expect(frames("bot_create").at(-1)?.args).toMatchObject({
      name: "Nova",
      picture: { engine: "gummy", material: "raspberry" },
    });
  });

  it("keeps a draft intact when a user decides not to discard it", async () => {
    const view = await openBotsList();
    await openNewBot(view);
    type(view, "bot_description", "Trip planning");
    flush(() => fireEvent.click(pressed(view, "Close New Bot")));
    await within(view.baseElement).findByRole("alertdialog");
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(document.querySelector('[role="alertdialog"]')).toBeNull());
    expect(element(doc(), '[name="bot_name"]')).toHaveProperty("value", "Nova");
    expect(element(doc(), '[name="bot_description"]')).toHaveProperty("value", "Trip planning");
    expect(frames("bot_create")).toHaveLength(0);
  });

  it("leaves the new Bot's Chat in the history a reload returns to", async () => {
    // A Bot made from the roster leaves the User in its Chat, so the phone's
    // history records that Chat: a reload lands in it rather than back on the
    // roster, and Back returns to that roster.
    history.replaceState(null, "");
    mobile();
    const view = await openBotsList();
    await openNewBot(view);
    flush(() => fireEvent.click(pressed(view, "Create Bot")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Nova"));

    // The screen the User is on is the one history holds.
    expect(history.state).toEqual({
      chat: "h-made-1",
      view: "chats",
      settings: false,
      search: false,
      section: null,
      bot: null,
    });

    // A reload lands in the new Bot's Chat.
    cleanup();
    const reloaded = renderApp();
    await waitFor(() => expect(element(reloaded, ".chat__name-text").textContent).toBe("Nova"));
    expect(reloaded.container.querySelector(".app--detail")).toBeTruthy();

    // Back leaves that Chat for the roster the Bot was made from.
    history.back();
    await waitFor(() => expect(reloaded.container.querySelector(".app--detail")).toBeNull());
    await waitFor(() => expect(element(reloaded, ".roster__name").textContent).toBe("Nova"));
    // The completed form must not leave an extra dialog step at the root.
    expect(history.state?.nehaDialog).toBeUndefined();
    expect(reloaded.baseElement.querySelector(".roster-create")).toBeNull();
    await drain();
  });

  it("defaults to gummy dice and sends the chosen material", async () => {
    history.replaceState(null, "");
    mobile();
    space.chats = [];
    const view = await openBotsList();
    await openNewBot(view, "Nora");
    const preview = () => formRoot().querySelector(".create-bot__preview .bav");
    expect(preview()?.getAttribute("data-avatar-engine")).toBe("gummy");
    expect(preview()?.querySelector(".bav__art--gummy")?.getAttribute("data-gummy-material")).toBe(
      "raspberry",
    );

    await openPicture(view);
    expect(document.querySelectorAll("[data-avatar-series]")).toHaveLength(6);
    pickPictureOption('[data-gummy-material-option="sea_salt"]');
    await acceptPicture(view);
    expect(preview()?.querySelector(".bav__art--gummy")?.getAttribute("data-gummy-material")).toBe(
      "sea_salt",
    );

    flush(() => fireEvent.click(pressed(view, "Create Bot")));
    await waitFor(() => expect(frames("bot_create")).toHaveLength(1));
    expect(frames("bot_create")[0]?.args).toMatchObject({
      name: "Nora",
      picture: { engine: "gummy", material: "sea_salt" },
    });
    expect(space.creates.at(-1)).toMatchObject({
      name: "Nora",
      picture: { engine: "gummy", material: "sea_salt" },
    });
  });

  it("keeps an explicit colour and look across name edits and a canceled picture change", async () => {
    history.replaceState(null, "");
    mobile();
    space.chats = [];
    const view = await openBotsList();
    await openNewBot(view, "Kite");
    await openPicture(view);
    pickPictureOption('[data-avatar-series="cat_ears"]');
    await waitFor(() => expect(document.querySelector('[data-cat-option="wink"]')).toBeTruthy());
    pickPictureOption('[data-cat-option="wink"]');
    pickPictureOption('[data-trait="colour"]');
    pickPictureOption('[data-colour-swatch="green"]');
    const preview = await acceptPicture(view);
    await waitFor(() =>
      expect(preview.querySelector("svg")?.getAttribute("data-cat-id")).toBe("wink"),
    );
    type(view, "bot_name", "Nova");
    await openPicture(view);
    pickPictureOption('[data-avatar-series="vermilion"]');
    fireEvent.keyDown(document, { key: "Escape" });
    await readyToCreate(view);
    expect(element(doc(), ".create-bot__preview .bav").classList.contains("bav-c--green")).toBe(
      true,
    );

    flush(() => fireEvent.click(pressed(view, "Create Bot")));
    await waitFor(() => expect(frames("bot_create")).toHaveLength(1));
    expect(frames("bot_create")[0]?.args).toMatchObject({
      name: "Nova",
      picture: { engine: "cat_ears", cat: "wink", colour: "green" },
    });
  });

  it("can create a Bot with the Neha Die (vermilion) brand avatar series", async () => {
    history.replaceState(null, "");
    mobile();
    space.chats = [];
    const view = await openBotsList();
    await openNewBot(view, "Brand");
    await openPicture(view);
    expect(document.querySelector('[data-avatar-series="dice"]')).toBeNull();
    pickPictureOption('[data-avatar-series="vermilion"]');
    expect(document.querySelectorAll("[data-vermilion-preview]")).toHaveLength(5);
    const preview = await acceptPicture(view);
    expect(preview.getAttribute("data-avatar-engine")).toBe("vermilion");

    flush(() => fireEvent.click(pressed(view, "Create Bot")));
    await waitFor(() => expect(frames("bot_create")).toHaveLength(1));
    expect(frames("bot_create")[0]?.args).toMatchObject({
      name: "Brand",
      picture: { engine: "vermilion" },
    });
  });

  it("can create a Bot with the Grok Bot avatar series", async () => {
    history.replaceState(null, "");
    mobile();
    space.chats = [];
    const view = await openBotsList();
    await openNewBot(view, "Grok");
    await openPicture(view);
    pickPictureOption('[data-avatar-series="grokbot"]');
    pickPictureOption('[data-grokbot-shape-option="cloud"]');
    pickPictureOption('[data-trait="variant"]');
    pickPictureOption('[data-grokbot-gaze-option="left"]');
    pickPictureOption('[data-trait="colour"]');
    pickPictureOption('[data-colour-swatch="blue"]');
    const preview = await acceptPicture(view);
    expect(preview?.getAttribute("data-avatar-engine")).toBe("grokbot");
    expect(preview?.classList.contains("bav-c--blue")).toBe(true);
    expect(preview?.querySelector("svg")?.getAttribute("data-grokbot-shape")).toBe("cloud");
    expect(preview?.querySelector("svg")?.getAttribute("data-grokbot-gaze")).toBe("left");

    flush(() => fireEvent.click(pressed(view, "Create Bot")));
    await waitFor(() => expect(frames("bot_create")).toHaveLength(1));
    expect(frames("bot_create")[0]?.args).toMatchObject({
      name: "Grok",
      picture: { engine: "grokbot", shape: "cloud", gaze: "left", colour: "blue" },
    });
  });

  it("can create a Bot with the Neha Cats illustrated series and preview its motion states", async () => {
    history.replaceState(null, "");
    mobile();
    space.chats = [];
    const view = await openBotsList();
    await openNewBot(view, "Mochi");
    await openPicture(view);
    pickPictureOption('[data-avatar-series="cat_coats"]');
    expect(document.querySelector('[data-trait="colour"]')).toBeNull();
    pickPictureOption('[data-cat-option="calico"]');
    pickPictureOption("[data-picture-motion]");
    const preview = await acceptPicture(view);
    expect(preview.getAttribute("data-avatar-engine")).toBe("cat_coats");
    expect(preview.querySelector("svg")?.getAttribute("data-cat-id")).toBe("calico");

    flush(() => fireEvent.click(pressed(view, "Create Bot")));
    await waitFor(() => expect(frames("bot_create")).toHaveLength(1));
    // Motion is a local preview, not part of the stored picture.
    expect(frames("bot_create")[0]?.args).toHaveProperty("picture", {
      engine: "cat_coats",
      cat: "calico",
    });
  });

  it("can create a Bot with the Pixel Guild avatar series", async () => {
    history.replaceState(null, "");
    mobile();
    space.chats = [];
    const view = await openBotsList();
    await openNewBot(view, "Ember");
    await openPicture(view);
    pickPictureOption('[data-avatar-series="pixel_guild"]');
    expect(document.querySelector('[data-trait="colour"]')).toBeNull();
    expect(document.querySelectorAll("[data-pixel-companion-option]")).toHaveLength(16);
    pickPictureOption('[data-pixel-companion-option="dragon"]');
    pickPictureOption('[data-trait="variant"]');
    pickPictureOption('[data-pixel-variant-option="b"]');
    const preview = await acceptPicture(view);
    expect(preview?.getAttribute("data-avatar-engine")).toBe("pixel_guild");
    expect(preview?.querySelector("svg")?.getAttribute("data-pixel-companion")).toBe("dragon");
    expect(preview?.querySelector("svg")?.getAttribute("data-pixel-variant")).toBe("b");

    flush(() => fireEvent.click(pressed(view, "Create Bot")));
    await waitFor(() => expect(frames("bot_create")).toHaveLength(1));
    expect(frames("bot_create")[0]?.args).toMatchObject({
      name: "Ember",
      picture: { engine: "pixel_guild", companion: "dragon", variant: "b" },
    });
  });

  it("keeps the look through name and colour edits in separate visits", async () => {
    history.replaceState(null, "");
    mobile();
    space.chats = [];
    const view = await openBotsList();
    await openNewBot(view, "");
    await openPicture(view);
    pickPictureOption('[data-avatar-series="cat_ears"]');
    pickPictureOption('[data-cat-option="hello"]');
    pickPictureOption('[data-trait="colour"]');
    expect(document.querySelectorAll("[data-colour-swatch]")).toHaveLength(11);
    flush(() => fireEvent.click(pressed(view, "Done")));
    const cat = () => element(doc(), ".create-bot__preview .bav");
    expect(cat().querySelector("svg")?.getAttribute("data-cat-id")).toBe("hello");
    type(view, "bot_name", "Nova");
    await readyToCreate(view);
    await openPicture(view);
    pickPictureOption('[data-trait="colour"]');
    pickPictureOption('[data-colour-swatch="green"]');
    await acceptPicture(view);
    expect(cat().querySelector("svg")?.getAttribute("data-cat-id")).toBe("hello");
    flush(() => fireEvent.click(pressed(view, "Create Bot")));
    await waitFor(() => expect(frames("bot_create")).toHaveLength(1));
    expect(frames("bot_create")[0]?.args).toMatchObject({
      name: "Nova",
      picture: { engine: "cat_ears", cat: "hello", colour: "green" },
    });
  });

  it("reads the Computers when the naming form opens", async () => {
    // A Bot is made on a Computer the User may choose, so the form reads the
    // Computers a new Bot can work on before it offers them.
    history.replaceState(null, "");
    mobile();
    const view = await openBotsList();
    expect(space.asked).not.toContain("computer_list");

    chooseNewBot(view);
    await waitFor(() => expect(space.asked).toContain("computer_list"));
    const menu = await computerMenu(view);
    expect(menu.getByRole("menuitemradio", { name: /Workstation/ })).toBeTruthy();
    await drain();
  });
});
