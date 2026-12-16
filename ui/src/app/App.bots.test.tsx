import { cleanup, fireEvent, waitFor } from "@solidjs/testing-library";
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

// The roster's New Bot form is a dialog in the document at every viewport. The
// setup page names its own Bot form the same way, so tests use the dialog root.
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

// Waits for the form's Computer select, which the Computers read fills.
async function computers(): Promise<HTMLSelectElement> {
  await waitFor(() => expect(formRoot().querySelector('[name="bot_computer"]')).toBeTruthy());
  return element<HTMLSelectElement>(doc(), '[name="bot_computer"]');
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

    expect(element(view, ".side-empty__title").textContent).toBe("No Bots yet");
    // The `+` shows no word, so its accessible name is what a reader hears,
    // and New Bot is an item of the menu it opens.
    expect(pressed(view, "New").getAttribute("aria-label")).toBe("New");
    openNewMenu(view);
    expect(newItem(view, "New Bot")?.textContent?.trim()).toBe("New Bot");

    // The dialog covers the list without replacing it, and asks for the name alone.
    await openNewBot(view, "");
    expect(element(doc(), '[name="bot_name"]')).toBeTruthy();
    expect(element(view, ".side-empty__title").textContent).toBe("No Bots yet");
    // A name that is not there yet sends nothing, and the form says why when
    // the enabled action is pressed.
    expect(pressed(view, "Create Bot").disabled).toBe(false);
  });

  it("makes no Bot where the Space has no Provider", async () => {
    // A Bot needs a Model to work with, and a Model comes from a Provider: the
    // client makes no Bot before one exists.
    space.providers = [];
    space.chats = [];
    const view = await openBotsList();

    // The roster says what a Bot is for, and the New menu holds no way to make one.
    expect(element(view, ".side-empty__title")).toBeTruthy();
    openNewMenu(view);
    expect(newItem(view, "New Bot")).toBeNull();
    // No create is asked for either: the Space is not asked to make one.
    await drain();
    expect(frames("bot_create")).toHaveLength(0);
  });

  it("makes no Bot where the Space has no default Model", async () => {
    // A Bot that follows the Space's default has nothing to run with while the
    // Space holds no default, so the client offers no way to make one.
    space.models = [];
    space.chats = [];
    const view = await openBotsList();

    expect(element(view, ".side-empty__title")).toBeTruthy();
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
    type(view, "bot_instructions", "Keep answers brief.\nUse one example.");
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
    const select = await computers();
    // With no choice the Bot runs on the Space Computer.
    expect(select.options[0]?.textContent).toBe("Default Computer");
    flush(() => fireEvent.change(select, { target: { value: space.computer.id } }));
    flush();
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
    // The Bot's details panel says which Computer the Bot works on; the Chat
    // header no longer repeats it.
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Nova"));
    expect(view.container.querySelector(".chat__sub")).toBeNull();
    await openBotPanel(view);
    await openBotTab(view, "computer");
    expect(element(view, ".bot-panel .page__body").textContent).toContain("Local Computer");
  });

  it("offers a working folder for a Local target and sends it with the create", async () => {
    // The Space's own default Computer can be Local; the folder field follows
    // whatever Computer the form will start the Bot on.
    space.hostedComputer.kind = "local";
    const view = await openBotsList();
    await openNewBot(view, "");
    await computers();
    await waitFor(() => expect(formRoot().querySelector('[name="bot_working_dir"]')).toBeTruthy());
    type(view, "bot_working_dir", " /projects/tickets ");
    type(view, "bot_name", "Nova");
    await readyToCreate(view);
    flush(() => fireEvent.click(pressed(view, "Create Bot")));

    await waitFor(() => expect(frames("bot_create")).toHaveLength(1));
    expect(frames("bot_create")[0]?.args).toMatchObject({
      name: "Nova",
      working_dir: "/projects/tickets",
    });
    expect(frames("bot_create")[0]?.args).not.toHaveProperty("computer");
  });

  it("sends no working folder for a Hosted or SSH target", async () => {
    space.otherComputer.kind = "ssh";
    space.otherComputer.online = true;
    space.otherComputer.ssh = {
      host: "build.example.com",
      port: 2222,
      username: "deploy",
      host_key_fingerprint: "SHA256:abc",
      auth_kind: "private_key",
      read_only: false,
    };
    space.otherComputer.ssh_status = "ready";
    const view = await openBotsList();
    await openNewBot(view, "");
    const select = await computers();
    // The default Hosted Computer takes no working folder.
    expect(formRoot().querySelector('[name="bot_working_dir"]')).toBeNull();

    // A Local target shows the field and keeps the typed folder.
    flush(() => fireEvent.change(select, { target: { value: space.computer.id } }));
    await waitFor(() => expect(formRoot().querySelector('[name="bot_working_dir"]')).toBeTruthy());
    type(view, "bot_working_dir", "/projects/tickets");

    // An SSH target hides the folder and never carries it into the create.
    flush(() => fireEvent.change(select, { target: { value: space.otherComputer.id } }));
    await waitFor(() => expect(formRoot().querySelector('[name="bot_working_dir"]')).toBeNull());
    type(view, "bot_name", "Nova");
    await readyToCreate(view);
    flush(() => fireEvent.click(pressed(view, "Create Bot")));
    await waitFor(() => expect(frames("bot_create")).toHaveLength(1));
    expect(frames("bot_create")[0]?.args).toMatchObject({
      name: "Nova",
      computer: space.otherComputer.id,
    });
    expect(frames("bot_create")[0]?.args).not.toHaveProperty("working_dir");
  });

  it("clears the working folder when a Local target moves between Local Computers", async () => {
    space.hostedComputer.kind = "local";
    space.otherComputer.online = true;
    const view = await openBotsList();
    await openNewBot(view, "");
    const select = await computers();
    await waitFor(() => expect(formRoot().querySelector('[name="bot_working_dir"]')).toBeTruthy());
    type(view, "bot_working_dir", "/from/default");

    // Moving from the default Local Computer to a specific Local Computer
    // keeps the field but clears the previous path.
    flush(() => fireEvent.change(select, { target: { value: space.computer.id } }));
    await waitFor(() =>
      expect(element<HTMLInputElement>(doc(), '[name="bot_working_dir"]').value).toBe(""),
    );
    type(view, "bot_working_dir", "/from/laptop");

    flush(() => fireEvent.change(select, { target: { value: space.otherComputer.id } }));
    await waitFor(() =>
      expect(element<HTMLInputElement>(doc(), '[name="bot_working_dir"]').value).toBe(""),
    );
    type(view, "bot_working_dir", "/from/studio");

    // Returning to the default Local Computer clears the specific one's path.
    flush(() => fireEvent.change(select, { target: { value: "" } }));
    await waitFor(() =>
      expect(element<HTMLInputElement>(doc(), '[name="bot_working_dir"]').value).toBe(""),
    );
    type(view, "bot_name", "Nova");
    await readyToCreate(view);
    flush(() => fireEvent.click(pressed(view, "Create Bot")));
    await waitFor(() => expect(frames("bot_create")).toHaveLength(1));
    expect(frames("bot_create")[0]?.args).toMatchObject({ name: "Nova" });
    expect(frames("bot_create")[0]?.args).not.toHaveProperty("working_dir");
    expect(frames("bot_create")[0]?.args).not.toHaveProperty("computer");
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
    space.computer.workspace = "";
    const view = await openBotsList();
    await openNewBot(view, "");

    await computers();
    const option = element<HTMLOptionElement>(
      doc(),
      `[name="bot_computer"] option[value="${space.computer.id}"]`,
    );
    expect(option.textContent).toBe("Workstation · Local Computer");
    expect(option.disabled).toBe(false);
  });

  it("offers a Computer that is offline without letting a Bot go to it", async () => {
    // A Computer that is offline is still the User's, so it stays in the list
    // where they can see it, but a Bot cannot work on it yet.
    space.computer.online = false;
    const view = await openBotsList();
    await openNewBot(view, "");

    await computers();
    const option = element<HTMLOptionElement>(
      doc(),
      `[name="bot_computer"] option[value="${space.computer.id}"]`,
    );
    expect(option.textContent).toBe("Workstation · Local Computer · Offline");
    expect(option.disabled).toBe(true);
    // The list says why it cannot be chosen.
    expect(element(doc(), ".field__hint").textContent).toContain(
      "An offline or unreachable Computer cannot take a new Bot yet.",
    );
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
    space.computer.workspace = "";
    space.otherComputer.workspace = "";
    space.otherComputer.online = true;
    const view = await openBotsList();
    await openNewBot(view, "");

    // Only a distinguishing tail shows. The value remains the full ID.
    await computers();
    const offered = () =>
      Array.from(
        document.querySelectorAll<HTMLOptionElement>('[name="bot_computer"] option'),
      ).filter((option) => option.value !== "");
    expect(offered().map((option) => option.textContent)).toEqual([
      "Computer · 0001 · Local Computer",
      "Computer · 0002 · Local Computer",
    ]);

    // Either one can be chosen, and the one chosen is the one that travels.
    const select = await computers();
    flush(() => fireEvent.change(select, { target: { value: space.otherComputer.id } }));
    flush();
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
    await waitFor(() => expect(pressed(view, "Cancel").disabled).toBe(true));
    expect(pressed(view, "Create Bot").disabled).toBe(true);
    // A way out that is not there does nothing.
    flush(() => fireEvent.click(pressed(view, "Cancel")));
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
      expect(element(doc(), ".field__error").textContent).toBe("Give the Bot a name first."),
    );
    const input = element<HTMLInputElement>(doc(), '[name="bot_name"]');
    const described = input.getAttribute("aria-describedby");
    expect(document.activeElement).toBe(input);
    expect(input.getAttribute("aria-invalid")).toBe("true");
    expect(described).toBeTruthy();
    expect(document.getElementById(described ?? "")?.textContent).toBe(
      "Give the Bot a name first.",
    );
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
      "a working directory must be an absolute path",
    );
    const view = await openBotsList();

    await openNewBot(view);
    flush(() => fireEvent.click(pressed(view, "Create Bot")));

    await waitFor(() =>
      expect(element(doc(), ".roster__form-error").textContent).toBe(
        "a working directory must be an absolute path",
      ),
    );
    expect(element(doc(), '[name="bot_name"]')).toHaveProperty("value", "Nova");
  });

  it("says why a refused working folder was not accepted and keeps the path", async () => {
    space.hostedComputer.kind = "local";
    space.refuse.bot_create = new ProtocolError(
      "invalid_argument",
      "a working directory must be an absolute path",
    );
    const view = await openBotsList();
    await openNewBot(view, "");
    await computers();
    await waitFor(() => expect(formRoot().querySelector('[name="bot_working_dir"]')).toBeTruthy());
    type(view, "bot_working_dir", "relative/folder");
    type(view, "bot_name", "Nova");
    await readyToCreate(view);
    flush(() => fireEvent.click(pressed(view, "Create Bot")));

    await waitFor(() =>
      expect(element(doc(), ".roster__form-error").textContent).toBe(
        "a working directory must be an absolute path",
      ),
    );
    expect(element(doc(), ".roster__form-error").textContent).not.toContain("name and picture");
    expect(element<HTMLInputElement>(doc(), '[name="bot_working_dir"]').value).toBe(
      "relative/folder",
    );
  });

  it("clears the form's own error when it is opened again", async () => {
    // A refusal belongs to the form that asked: opening the form again starts
    // clean, so a name that is not there is not met with the last one's answer.
    space.refuse.bot_create = new ProtocolError("failed_precondition", "connect a Provider first");
    const view = await openBotsList();

    await openNewBot(view);
    flush(() => fireEvent.click(pressed(view, "Create Bot")));
    await waitFor(() => expect(element(doc(), '.roster-create [role="alert"]')).toBeTruthy());

    flush(() => fireEvent.click(pressed(view, "Cancel")));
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

  it("closes the form without making a Bot", async () => {
    // A name that is not right yet is not a Bot, so the action is undone rather
    // than left open over the list.
    const view = await openBotsList();

    await openNewBot(view, "");
    expect(document.activeElement).toBe(element(doc(), '[name="bot_name"]'));
    flush(() => fireEvent.click(pressed(view, "Cancel")));

    expect(frames("bot_create")).toHaveLength(0);
    expect(document.querySelector('[name="bot_name"]')).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(pressed(view, "New")));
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
    await drain();
  });

  it("defaults to gummy dice and sends the chosen material", async () => {
    history.replaceState(null, "");
    mobile();
    space.chats = [];
    const view = await openBotsList();
    chooseNewBot(view);
    await waitFor(() => expect(document.querySelector(".roster-create")).toBeTruthy());

    expect(formRoot().querySelectorAll("[data-avatar-series]")).toHaveLength(6);
    expect(formRoot().querySelectorAll("[data-gummy-material-option]")).toHaveLength(6);
    const preview = () => formRoot().querySelector(".create-bot__preview .bav");
    expect(preview()?.getAttribute("data-avatar-engine")).toBe("gummy");
    expect(preview()?.querySelector(".bav__art--gummy")?.getAttribute("data-gummy-material")).toBe(
      "raspberry",
    );

    type(view, "bot_name", "Nora");
    await readyToCreate(view);
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(doc(), '[data-gummy-material-option="sea_salt"]')),
    );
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

  it("rolls a d20 and sends the result with the chosen colour", async () => {
    history.replaceState(null, "");
    mobile();
    space.chats = [];
    const view = await openBotsList();
    chooseNewBot(view);
    await waitFor(() => expect(document.querySelector(".roster-create")).toBeTruthy());

    // Switching to the classic dice series offers the eleven coat colours and d20 roll.
    flush(() => fireEvent.click(element<HTMLButtonElement>(doc(), '[data-avatar-series="dice"]')));
    expect(formRoot().querySelectorAll("[data-colour-swatch]")).toHaveLength(11);
    const preview = () => formRoot().querySelector(".create-bot__preview .bav");
    expect(preview()?.getAttribute("data-avatar-engine")).toBe("dice");
    expect(preview()?.classList.contains("bav-c--violet")).toBe(true);
    expect(formRoot().querySelector("svg[data-die-value]")?.getAttribute("data-die-value")).toBe(
      "1",
    );

    type(view, "bot_name", "Nova");
    await readyToCreate(view);
    flush(() =>
      fireEvent.click(
        element<HTMLButtonElement>(doc(), '[data-colour-swatch][aria-label="Green"]'),
      ),
    );
    expect(preview()?.getAttribute("data-avatar-engine")).toBe("dice");
    expect(preview()?.classList.contains("bav-c--green")).toBe(true);

    // A reroll replaces the pose, landing on pose 20 with this seed.
    vi.spyOn(Math, "random").mockReturnValue(0.999);
    flush(() => fireEvent.click(pressed(view, "Roll again")));
    expect(formRoot().querySelector("svg[data-die-value]")?.getAttribute("data-die-value")).toBe(
      "20",
    );
    expect(preview()?.querySelector("svg[data-die-value]")?.getAttribute("data-die-value")).toBe(
      "20",
    );

    flush(() => fireEvent.click(pressed(view, "Create Bot")));
    await waitFor(() => expect(frames("bot_create")).toHaveLength(1));
    expect(frames("bot_create")[0]?.args).toMatchObject({
      name: "Nova",
      picture: { engine: "dice", colour: "green", value: 20 },
    });
    expect(space.creates.at(-1)).toMatchObject({
      name: "Nova",
      picture: { engine: "dice", colour: "green", value: 20 },
    });
  });

  it("can create a Bot with the Grok Bot avatar series", async () => {
    history.replaceState(null, "");
    mobile();
    space.chats = [];
    const view = await openBotsList();
    chooseNewBot(view);
    await waitFor(() => expect(document.querySelector(".roster-create")).toBeTruthy());

    type(view, "bot_name", "Grok");
    await readyToCreate(view);
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(doc(), '[data-avatar-series="grokbot"]')),
    );
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(doc(), '[data-grokbot-shape-option="cloud"]')),
    );
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(doc(), '[data-grokbot-gaze-option="left"]')),
    );
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(doc(), '[data-colour-swatch][aria-label="Blue"]')),
    );

    const preview = formRoot().querySelector(".create-bot__preview .bav");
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
    chooseNewBot(view);
    await waitFor(() => expect(document.querySelector(".roster-create")).toBeTruthy());

    type(view, "bot_name", "Mochi");
    await readyToCreate(view);
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(doc(), '[data-avatar-series="cat_coats"]')),
    );
    // Series B illustrated cats own fixed fur palettes and render no coat swatches.
    expect(formRoot().querySelectorAll("[data-colour-swatch]")).toHaveLength(0);
    flush(() => fireEvent.click(element<HTMLButtonElement>(doc(), '[data-cat-option="calico"]')));
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(doc(), '[data-cat-state-option="waiting"]')),
    );

    const preview = formRoot().querySelector(".create-bot__preview .bav");
    expect(preview?.getAttribute("data-avatar-engine")).toBe("cat_coats");
    expect(preview?.classList.contains("bav--waiting")).toBe(true);
    expect(preview?.querySelector("svg")?.getAttribute("data-cat-id")).toBe("calico");

    flush(() => fireEvent.click(pressed(view, "Create Bot")));
    await waitFor(() => expect(frames("bot_create")).toHaveLength(1));
    expect(frames("bot_create")[0]?.args).toMatchObject({
      name: "Mochi",
      picture: { engine: "cat_coats", cat: "calico" },
    });
  });

  it("can create a Bot with the Pixel Guild avatar series", async () => {
    history.replaceState(null, "");
    mobile();
    space.chats = [];
    const view = await openBotsList();
    chooseNewBot(view);
    await waitFor(() => expect(document.querySelector(".roster-create")).toBeTruthy());

    type(view, "bot_name", "Ember");
    await readyToCreate(view);
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(doc(), '[data-avatar-series="pixel_guild"]')),
    );
    expect(formRoot().querySelectorAll("[data-colour-swatch]")).toHaveLength(0);
    expect(formRoot().querySelectorAll("[data-pixel-companion-option]")).toHaveLength(16);
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(doc(), '[data-pixel-companion-option="dragon"]')),
    );
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(doc(), '[data-pixel-variant-option="b"]')),
    );

    const preview = formRoot().querySelector(".create-bot__preview .bav");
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

  it("keeps the roll through name and colour edits", async () => {
    history.replaceState(null, "");
    mobile();
    space.chats = [];
    const view = await openBotsList();
    chooseNewBot(view);
    await waitFor(() => expect(document.querySelector(".roster-create")).toBeTruthy());
    flush(() => fireEvent.click(element<HTMLButtonElement>(doc(), '[data-avatar-series="dice"]')));

    const shown = () =>
      formRoot().querySelector("svg[data-die-value]")?.getAttribute("data-die-value");
    expect(shown()).toBe("1");
    type(view, "bot_name", "Kite");
    expect(shown()).toBe("1");
    flush(() =>
      fireEvent.click(
        element<HTMLButtonElement>(doc(), '[data-colour-swatch][aria-label="Green"]'),
      ),
    );
    expect(shown()).toBe("1");
    vi.spyOn(Math, "random").mockReturnValue(0.5);
    flush(() => fireEvent.click(pressed(view, "Roll again")));
    expect(shown()).toBe("11");
    type(view, "bot_name", "Nova ");
    expect(shown()).toBe("11");
  });

  it("keeps the rolled result when only the colour is picked", async () => {
    history.replaceState(null, "");
    mobile();
    space.chats = [];
    const view = await openBotsList();
    chooseNewBot(view);
    await waitFor(() => expect(document.querySelector(".roster-create")).toBeTruthy());
    flush(() => fireEvent.click(element<HTMLButtonElement>(doc(), '[data-avatar-series="dice"]')));
    type(view, "bot_name", "Nova");
    await readyToCreate(view);
    flush(() =>
      fireEvent.click(
        element<HTMLButtonElement>(doc(), '[data-colour-swatch][aria-label="Green"]'),
      ),
    );
    flush(() => fireEvent.click(pressed(view, "Create Bot")));
    await waitFor(() => expect(frames("bot_create")).toHaveLength(1));
    expect(frames("bot_create")[0]?.args).toMatchObject({
      name: "Nova",
      picture: { engine: "dice", colour: "green", value: 1 },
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
    await computers();
    const option = element<HTMLOptionElement>(
      doc(),
      `[name="bot_computer"] option[value="${space.computer.id}"]`,
    );
    expect(option.textContent).toBe("Workstation · Local Computer");
    await drain();
  });
});
