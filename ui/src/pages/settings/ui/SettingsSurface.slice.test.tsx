import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, createStore, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  ApprovalMode,
  Bot,
  Commands,
  Computer,
  DeploymentConfig,
  InFlightMode,
  Model,
  Provider,
  User,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import {
  closeShortcutLayer,
  forgetShortcutLayers,
  openShortcutLayer,
} from "@/shared/lib/interaction";
import { deploymentConfigOf, hostAccountOf } from "@/test/builders";
import { createFakeSpace, type FakeSpace } from "@/test/fakeSpace";
import { stubApi } from "@/test/view";
import type { SettingsSection } from "../model/route";
import { emptySettingsState, type SettingsState } from "../model/store";
import SettingsPage from "./SettingsPage";

interface MountOptions {
  section?: SettingsSection | null;
  mobile?: boolean;
  deployment?: Partial<DeploymentConfig>;
  outsideButtonLabel?: string;
  setup?: (space: FakeSpace) => void;
}

const onEscapeKeydown = (event: KeyboardEvent) => {
  if (event.defaultPrevented || event.isComposing) return;
  if (event.key === "Escape" && closeShortcutLayer()) event.preventDefault();
};

function mountSettings(options: MountOptions = {}) {
  const { space, createCommands } = createFakeSpace();
  space.reset();
  options.setup?.(space);
  stubApi({ space, deployment: options.deployment });
  const typedCommands = createCommands() as unknown as Commands;

  if (options.mobile) {
    history.replaceState({ settings: true }, "", "/");
  }

  const [state, setState] = createStore<SettingsState>({
    ...emptySettingsState(),
    deployment: deploymentConfigOf({
      account: hostAccountOf({
        id: space.account.id,
        display_name: space.account.display_name,
      }),
      ...options.deployment,
    }),
  });
  const [account, setAccount] = createSignal(space.account);
  const [shell, setShell] = createStore<{ providers: Provider[]; models: Model[] }>({
    providers: space.providers,
    models: space.models,
  });
  const [chat, setChat] = createStore<{ computers: Computer[]; bots: Bot[]; users: User[] }>({
    computers: space.computers,
    bots: [space.bot],
    users: space.users,
  });
  const [open, setOpen] = createSignal(true);
  const [section, setSection] = createSignal<SettingsSection | null>(
    options.section !== undefined ? options.section : options.mobile ? null : "preferences",
  );
  const [mobile] = createSignal(options.mobile ?? false);
  const [computerEvents, setComputerEvents] = createSignal(0);
  const [ruleEvents, setRuleEvents] = createSignal(0);

  document.addEventListener("keydown", onEscapeKeydown);
  openShortcutLayer({ id: "settings", close: () => setOpen(false) });

  const readPreferences = async () => {
    const answer = await typedCommands.command("preference_list");
    setState((draft) => {
      draft.inFlightMode = answer.in_flight_mode;
      draft.approvalMode = answer.approval_mode ?? "standard";
      draft.autoReviewAvailable = answer.auto_review_available ?? null;
      draft.reviewModelConfigured = answer.review_model_configured ?? null;
      draft.reviewModelEffective = answer.review_model_effective ?? null;
      draft.approvalExceptions = answer.approval_exceptions ?? [];
    });
  };

  const view = render(() => (
    <>
      {options.outsideButtonLabel ? (
        <button type="button">{options.outsideButtonLabel}</button>
      ) : null}
      <SettingsPage
        commands={typedCommands}
        state={state}
        setState={setState}
        account={account}
        setAccount={setAccount}
        chat={chat}
        shell={shell}
        setComputers={(computers) =>
          setChat((draft) => {
            draft.computers = computers;
          })
        }
        readComputers={async () => {
          const list = await typedCommands.command("computer_list");
          setChat((draft) => {
            draft.computers = list;
          });
          return list;
        }}
        setProvidersModels={(providers, models) => {
          setShell((draft) => {
            draft.providers = providers;
            draft.models = models;
          });
        }}
        refreshVault={async () => "ready"}
        computerEvents={computerEvents}
        ruleEvents={ruleEvents}
        open={open}
        section={section}
        mobile={mobile}
        onSection={setSection}
        onClose={() => setOpen(false)}
        requestAccountFocus={() => {}}
        vaultPanel={() => (
          <div>
            <h2>Vault</h2>
          </div>
        )}
        pluginsPanel={() => (
          <div>
            <h2>Plugins</h2>
          </div>
        )}
        automationsPanel={() => (
          <div>
            <h2>Automations</h2>
          </div>
        )}
        onOpenDesktop={() => {}}
        onSessionExpired={() => {}}
        onLeaveSpace={() => {}}
        onEnterDeviceCode={() => {}}
        signOut={() => {}}
        signOutEverywhere={async () => true}
        spaceMuted={false}
        onSpaceMuted={async () => true}
        loadMutes={async () => {}}
        readInFlightMode={readPreferences}
        writeInFlightMode={async (mode: InFlightMode) => {
          const answer = await typedCommands.command("preference_set", { in_flight_mode: mode });
          setState((draft) => {
            draft.inFlightMode = answer.in_flight_mode;
          });
        }}
        readApprovalMode={readPreferences}
        writeApprovalMode={async (mode: ApprovalMode) => {
          const answer = await typedCommands.command("preference_approval_mode_set", {
            approval_mode: mode,
          });
          setState((draft) => {
            draft.approvalMode = answer.approval_mode ?? mode;
          });
        }}
        writeReviewModel={async (model: string | null) => {
          await typedCommands.command("space_review_model_set", { model });
          await readPreferences();
        }}
        soloLocal={false}
        memberCount={space.users.length}
        hostIdentity={null}
        onHostIdentityChange={() => {}}
        lockedOutIfSignedOut={false}
      />
    </>
  ));

  return {
    view,
    space,
    state,
    setOpen,
    setSection,
    setAccount,
    setComputerEvents,
    setRuleEvents,
  };
}

function getDialog(): HTMLElement {
  return within(document.body).getByRole("dialog");
}

function getPane(name: string): HTMLElement {
  return within(getDialog()).getByRole("region", {
    name: name === "Members" ? /^Members/ : name,
  });
}

function navItem(id: string): HTMLButtonElement {
  const nav = within(getDialog()).getByRole("navigation", { name: "Settings sections" });
  const item = nav.querySelector<HTMLButtonElement>(`button[data-section="${id}"]`);
  if (!item) throw new Error(`no Settings nav item for ${id}`);
  return item;
}

function allNavItems(): HTMLButtonElement[] {
  const nav = within(getDialog()).getByRole("navigation", { name: "Settings sections" });
  return Array.from(nav.querySelectorAll<HTMLButtonElement>("button[data-section]"));
}

function focusables(dialog: HTMLElement): HTMLElement[] {
  return Array.from(
    dialog.querySelectorAll<HTMLElement>(
      'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])',
    ),
  );
}

async function openApprovals(options: Omit<MountOptions, "section"> = {}) {
  const mounted = mountSettings({ ...options, section: "approvals" });
  const dialog = await waitFor(() => getDialog());
  await waitFor(() => expect(dialog.getAttribute("aria-busy")).toBe("false"));
  await waitFor(() => expect(getPane("Approvals").textContent).toContain("Approval mode"));
  return mounted;
}

function approvalButton(name: RegExp) {
  return within(getPane("Approvals")).getByRole("button", { name });
}

async function pickChoice(label: RegExp, choice: string) {
  const trigger = await waitFor(() => {
    const btn = approvalButton(label);
    expect(btn).toHaveProperty("disabled", false);
    return btn;
  });
  flush(() => fireEvent.click(trigger));
  const item = await within(document.body).findByRole("menuitemradio", { name: choice });
  flush(() => fireEvent.click(item));
}

async function chooseApprovalMode(label: string) {
  const radio = await waitFor(() => {
    const input = within(document.body).getByRole("radio", { name: label }) as HTMLInputElement;
    expect(input.disabled).toBe(false);
    return input;
  });
  flush(() => fireEvent.click(radio));
}

function offerReviewModels(space: FakeSpace) {
  const base = space.models[0];
  if (!base) throw new Error("no default Model");
  space.approvalMode = "auto";
  space.models = [
    base,
    { ...base, id: "m2", name: "mini", display_name: "Mini", is_default: false },
  ];
}

async function saveReviewModel(space: FakeSpace) {
  await pickChoice(/^Review model:/, "Mini");
  const confirm = await within(document.body).findByRole("button", { name: "Change" });
  expect(space.reviewModelSets).toEqual([]);
  flush(() => fireEvent.click(confirm));
}

describe("SettingsSurface slice", () => {
  afterEach(async () => {
    document.removeEventListener("keydown", onEscapeKeydown);
    cleanup();
    for (let turn = 0; turn < 3; turn += 1) {
      await new Promise<void>((resolve) => setImmediate(resolve));
    }
    vi.restoreAllMocks();
    forgetShortcutLayers();
    flush(() => setLocale("en-US"));
    history.replaceState(null, "", "/");
  });

  it("only saves the Space review Model after confirmation", async () => {
    const { space } = await openApprovals({ setup: offerReviewModels });
    await saveReviewModel(space);
    await waitFor(() => expect(space.reviewModelSets).toEqual(["m2"]));
    await waitFor(() => expect(approvalButton(/^Review model: Mini$/)).toBeTruthy());
    expect(space.reviewModelConfigured).toBe("m2");
  });

  it("restores the saved approval Model when saving the new one is refused", async () => {
    const { space } = await openApprovals({ setup: offerReviewModels });
    space.refuse.space_review_model_set = new Error("denied");
    await saveReviewModel(space);
    await waitFor(() =>
      expect(getPane("Approvals").textContent).toContain("The review model was not saved."),
    );
    expect(approvalButton(/^Review model: Default model/)).toBeTruthy();
    expect(space.reviewModelSets).toEqual([]);
    expect(space.reviewModelConfigured).toBeNull();
  });

  it("shows the Space approval Model even when the only Provider is personal", async () => {
    await openApprovals({
      setup: (space) => {
        const base = space.models[0];
        const provider = space.providers[0];
        if (!base || !provider) throw new Error("no default Model and Provider");
        space.approvalMode = "auto";
        space.providers = [{ ...provider, scope: "personal" }];
        space.models = [{ ...base, scope: "personal" }];
      },
    });
    flush(() => fireEvent.click(approvalButton(/^Review model:/)));
    // A personal Model is never offered as the Space's review Model.
    const menu = within(await within(document.body).findByRole("menu"));
    expect(menu.getAllByRole("menuitemradio")).toEqual([
      menu.getByRole("menuitemradio", { name: "Default model", checked: true }),
    ]);
  });

  it("keeps Permissions working for an older Space that omits the review Model fields", async () => {
    await openApprovals({
      setup: (space) => {
        space.omitReviewModelFields = true;
        space.approvalMode = "auto";
      },
    });
    const content = getPane("Approvals").textContent ?? "";
    expect(content).toContain("Approval mode");
    expect(content).toContain("No usable review model");
  });

  it("does not report an older Space's unstated review model as none", async () => {
    await openApprovals({
      setup: (space) => {
        space.omitReviewModelFields = true;
        space.reviewModelAvailable = true;
        space.approvalMode = "auto";
      },
    });
    await waitFor(() =>
      expect(getPane("Approvals").textContent).toContain(
        "This deployment hasn’t reported a review model.",
      ),
    );
    expect(getPane("Approvals").textContent).not.toContain("No usable review model");
  });

  it("confirms before relaxing the payment rule and can restore it directly", async () => {
    const { space } = await openApprovals();
    await pickChoice(/^Payment confirmation: Ask every time/, "Follow approval mode");
    const follow = await within(document.body).findByRole("button", {
      name: "Follow approval mode",
    });
    expect(space.exceptionToggles).toEqual([]);
    flush(() => fireEvent.click(follow));
    await waitFor(() =>
      expect(space.exceptionToggles).toEqual([{ id: "builtin:payments", enabled: false }]),
    );
    await pickChoice(/^Payment confirmation: Follow approval mode/, "Ask every time");
    await waitFor(() =>
      expect(space.exceptionToggles.at(-1)).toEqual({ id: "builtin:payments", enabled: true }),
    );
  });

  it("keeps the exception draft when canceling composition or dismissing the discard prompt", async () => {
    const { space } = await openApprovals();
    flush(() => fireEvent.click(approvalButton(/Add exception.*Ask first/)));
    const input = within(getPane("Approvals")).getByRole("textbox");
    const draft = "发送报价前";
    input.focus();
    flush();
    fireEvent.input(input, { target: { value: draft } });
    flush();
    flush(() => fireEvent.keyDown(input, { key: "Escape", isComposing: true }));
    expect(within(document.body).queryByRole("alertdialog")).toBeNull();
    expect(input.isConnected).toBe(true);
    flush(() => fireEvent.keyDown(input, { key: "Escape" }));
    const keep = await within(document.body).findByText("Keep editing", { selector: "button" });
    flush(() => fireEvent.click(keep));
    await waitFor(() => expect(document.activeElement).toBe(input));
    expect(input).toHaveProperty("value", draft);
    expect(space.exceptionAdds).toEqual([]);
  });

  it("adds and removes a plain-language exception without changing approval mode", async () => {
    const { space } = await openApprovals();
    flush(() => fireEvent.click(approvalButton(/Add exception.*Ask first/)));
    const input = within(getPane("Approvals")).getByRole("textbox");
    flush(() => fireEvent.input(input, { target: { value: "Ask before sending invoices" } }));
    flush(() => fireEvent.click(approvalButton(/^Add$/)));
    await waitFor(() =>
      expect(space.exceptionAdds).toEqual([{ effect: "ask", text: "Ask before sending invoices" }]),
    );
    await waitFor(() =>
      expect(getPane("Approvals").textContent).toContain("Ask before sending invoices"),
    );

    flush(() => fireEvent.click(approvalButton(/^Remove exception/)));
    expect(space.exceptionRemoves).toEqual([]);
    flush(() => fireEvent.click(approvalButton(/^Remove$/)));
    await waitFor(() => expect(space.exceptionRemoves).toEqual(["exception-1"]));
    await waitFor(() =>
      expect(getPane("Approvals").textContent).not.toContain("Ask before sending invoices"),
    );
  });

  it("pauses saved allow rules outside Auto review and reuses them when it resumes", async () => {
    const { space } = await openApprovals({
      setup: (s) => {
        s.approvalMode = "auto";
      },
    });
    const scope = () => within(getPane("Approvals"));
    const addAllow = /Add exception.*Never ask/;
    flush(() => fireEvent.click(approvalButton(addAllow)));
    const input = scope().getByRole("textbox");
    flush(() => fireEvent.input(input, { target: { value: "Allow routine status updates" } }));
    flush(() => fireEvent.click(approvalButton(/^Add$/)));
    await waitFor(() =>
      expect(space.exceptionAdds).toEqual([
        { effect: "allow", text: "Allow routine status updates" },
      ]),
    );
    await chooseApprovalMode("Standard");
    await waitFor(() => expect(space.approvalMode).toBe("standard"));
    expect(scope().getByText("Allow routine status updates")).toBeTruthy();
    expect(scope().queryByRole("button", { name: addAllow })).toBeNull();
    await chooseApprovalMode("Auto review");
    await waitFor(() => expect(space.approvalMode).toBe("auto"));
    expect(scope().getByText("Allow routine status updates")).toBeTruthy();
    expect(approvalButton(addAllow)).toBeTruthy();
  });

  it("binds a command rule to the Bot and computer shown in Tool permissions", async () => {
    const { space } = await openApprovals();
    flush(() => fireEvent.click(approvalButton(/View and manage/)));
    flush(() => fireEvent.click(approvalButton(/Add file or command rule/)));
    await pickChoice(/^Action:/, "Run commands");
    const command = within(getPane("Approvals")).getByRole("textbox", {
      name: "Command prefix",
    });
    flush(() => fireEvent.input(command, { target: { value: "git status" } }));
    flush(() => fireEvent.click(approvalButton(/^Add rule$/)));
    await waitFor(() =>
      expect(space.ruleAdds).toEqual([
        {
          bot: space.bot.id,
          computer: space.bot.computer,
          effect: "ask",
          tool: "shell",
          command_prefix: "git status",
          path_prefix: null,
        },
      ]),
    );
    await waitFor(() => expect(approvalButton(/Remove permission for .*git status/)).toBeTruthy());
  });

  it("changes a Local Computer's execution policy inline in Permissions", async () => {
    const { space } = await openApprovals();
    await pickChoice(/^Execution for Workstation: Ask once/, "Run directly");
    await waitFor(() =>
      expect(space.computerPolicies).toEqual([{ computer: "p1", policy: "allow" }]),
    );
    await waitFor(() =>
      expect(approvalButton(/^Execution for Workstation: Run directly/)).toBeTruthy(),
    );
  });

  it("removes a saved rule from Permissions", async () => {
    const { space } = await openApprovals({
      setup: (s) => {
        s.rules = [
          {
            rule: "rule1",
            bot: s.bot.id,
            user: s.account.id,
            seq: "1",
            effect: "allow",
            tool: "shell",
            command_prefix: "git",
            path_prefix: null,
            screen: false,
          },
        ];
      },
    });
    flush(() => fireEvent.click(approvalButton(/View and manage/)));
    const dialog = within(getDialog());
    const remove = await dialog.findByRole("button", { name: /Remove permission for .*git/ });
    flush(() => fireEvent.click(remove));
    expect(space.ruleRemoves).toEqual([]);
    flush(() => fireEvent.click(dialog.getByRole("button", { name: "Remove" })));
    await waitFor(() => expect(space.ruleRemoves).toEqual(["rule1"]));
    await waitFor(() => expect(dialog.queryByText("git")).toBeNull());
  });

  it("follows another client's rule change while Permissions is open", async () => {
    const { space, setRuleEvents } = await openApprovals({
      setup: (s) => {
        s.rules = [
          {
            rule: "rule1",
            bot: s.bot.id,
            user: s.account.id,
            seq: "1",
            effect: "allow",
            tool: "shell",
            command_prefix: "git",
            path_prefix: null,
            screen: false,
          },
        ];
      },
    });
    flush(() => fireEvent.click(approvalButton(/View and manage/)));
    await waitFor(() => expect(approvalButton(/Remove permission for .*git/)).toBeTruthy());

    space.rules = [
      ...space.rules,
      {
        rule: "rule2",
        bot: space.bot.id,
        user: space.account.id,
        seq: "2",
        effect: "ask",
        tool: "shell",
        command_prefix: "docker",
        path_prefix: null,
        screen: false,
      },
    ];
    flush(() => setRuleEvents((count) => count + 1));
    await waitFor(() => expect(approvalButton(/Remove permission for .*docker/)).toBeTruthy());
  });

  it("follows another client's approval exception change while Permissions is open", async () => {
    const { space, setRuleEvents } = await openApprovals();
    expect(approvalButton(/^Payment confirmation: Ask every time/)).toBeTruthy();

    space.approvalExceptions = [
      {
        id: "builtin:payments",
        effect: "ask",
        text: "",
        enabled: false,
        created_at: 0,
      },
    ];
    flush(() => setRuleEvents((count) => count + 1));
    await waitFor(() =>
      expect(approvalButton(/^Payment confirmation: Follow approval mode/)).toBeTruthy(),
    );
  });

  it("is a modal dialog that opens on its Close control", async () => {
    mountSettings();
    const dialog = await waitFor(() => getDialog());
    expect(dialog.getAttribute("role")).toBe("dialog");
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    expect(dialog.getAttribute("aria-labelledby")).toBe("settings-title");
    expect(document.activeElement).toBe(
      within(dialog).getByRole("button", { name: "Close Settings" }),
    );
  });

  it("keeps Tab inside the dialog and closes on Escape", async () => {
    mountSettings();
    const dialog = await waitFor(() => getDialog());
    await waitFor(() =>
      expect(dialog.querySelector('fieldset[aria-label="Theme"] button')).toBeTruthy(),
    );
    const stops = () => focusables(dialog);
    const first = () => stops()[0];
    const last = () => stops()[stops().length - 1];

    last()?.focus();
    flush(() => fireEvent.keyDown(last() as HTMLElement, { key: "Tab" }));
    expect(document.activeElement).toBe(first());
    first()?.focus();
    flush(() => fireEvent.keyDown(first() as HTMLElement, { key: "Tab", shiftKey: true }));
    expect(document.activeElement).toBe(last());

    flush(() => fireEvent.keyDown(last() as HTMLElement, { key: "Escape" }));
    await waitFor(() => expect(within(document.body).queryByRole("dialog")).toBeNull());
  });

  it("keeps the keyboard when a press lands on the dialog's words", async () => {
    mountSettings();
    const dialog = await waitFor(() => getDialog());
    const closeBtn = within(dialog).getByRole("button", { name: "Close Settings" });
    (document.activeElement as HTMLElement).blur();
    expect(document.activeElement).toBe(document.body);
    flush(() => fireEvent.keyDown(document, { key: "Tab" }));
    expect(document.activeElement).toBe(closeBtn);
    (document.activeElement as HTMLElement).blur();
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(within(document.body).queryByRole("dialog")).toBeNull());
  });

  it("pulls a focus that lands outside the dialog back inside it", async () => {
    mountSettings({ outsideButtonLabel: "Outside control" });
    const dialog = await waitFor(() => getDialog());
    const closeBtn = within(dialog).getByRole("button", { name: "Close Settings" });
    within(document.body).getByRole("button", { name: "Outside control" }).focus();
    await waitFor(() => expect(document.activeElement).toBe(closeBtn));
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(within(document.body).queryByRole("dialog")).toBeNull());
  });

  it("keeps the keyboard when the phone's list leaves the screen", async () => {
    mountSettings({ mobile: true, section: null });
    const dialog = await waitFor(() => getDialog());
    flush(() => fireEvent.click(navItem("members")));
    await waitFor(() => expect(getPane("Members").textContent).toContain("Ada"));
    const back = within(dialog).getByRole("button", { name: "Back to Settings" });
    await waitFor(() => expect(document.activeElement).toBe(back));
    (document.activeElement as HTMLElement).blur();
    flush(() => fireEvent.keyDown(document, { key: "Tab" }));
    expect(dialog.contains(document.activeElement)).toBe(true);
    (document.activeElement as HTMLElement).blur();
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(within(document.body).queryByRole("dialog")).toBeNull());
  });

  it("keeps a phone pane's Back in the fixed head and returns focus to its row", async () => {
    mountSettings({ mobile: true, section: null });
    const dialog = await waitFor(() => getDialog());
    const title = () => document.getElementById("settings-title");
    expect(title()?.textContent).toBe("Settings");
    expect(within(dialog).queryByRole("button", { name: "Back to Settings" })).toBeNull();

    flush(() => fireEvent.click(navItem("members")));
    await waitFor(() => expect(getPane("Members").textContent).toContain("Ada"));
    const back = within(dialog).getByRole("button", { name: "Back to Settings" });
    const head = title()?.closest("header");
    expect(head?.contains(back)).toBe(true);
    expect(getPane("Members").contains(back)).toBe(false);
    expect(title()?.textContent).toBe("Members & invitations");
    await waitFor(() => expect(document.activeElement).toBe(back));

    flush(() => fireEvent.click(back));
    await waitFor(() =>
      expect(within(dialog).queryByRole("button", { name: "Back to Settings" })).toBeNull(),
    );
    expect(title()?.textContent).toBe("Settings");
    await waitFor(() => expect(document.activeElement).toBe(navItem("members")));
  });

  it("steps out of a phone tool picker before leaving its rule editor", async () => {
    const { space } = await openApprovals({ mobile: true });
    flush(() => fireEvent.click(approvalButton(/View and manage/)));
    flush(() => fireEvent.click(approvalButton(/Add file or command rule/)));
    await waitFor(() => expect(history.state?.nehaSettingsSubpage?.depth).toBe(1));
    const action = approvalButton(/^Action:/);
    flush(() => fireEvent.click(action));
    await waitFor(() => expect(history.state?.nehaSettingsSubpage?.depth).toBe(2));
    expect(action.getAttribute("aria-expanded")).toBe("true");

    history.back();
    await waitFor(() => expect(action.getAttribute("aria-expanded")).toBe("false"));
    await waitFor(() => expect(history.state?.nehaSettingsSubpage?.depth).toBe(1));
    expect(approvalButton(/^Action:/)).toBe(action);
    history.back();
    await waitFor(() => expect(approvalButton(/View and manage/)).toBeTruthy());
    expect(space.ruleAdds).toEqual([]);
  });

  it("keeps an unfinished exception when phone Back is canceled", async () => {
    const { space } = await openApprovals({ mobile: true });
    flush(() => fireEvent.click(approvalButton(/Add exception.*Ask first/)));
    const input = within(getPane("Approvals")).getByRole("textbox");
    flush();
    fireEvent.input(input, { target: { value: "Sending an invoice" } });
    flush();
    await waitFor(() => expect(history.state?.nehaSettingsSubpage?.depth).toBe(1));

    history.back();
    const keep = await within(document.body).findByText("Keep editing", { selector: "button" });
    flush(() => fireEvent.click(keep));
    await waitFor(() => expect(document.activeElement).toBe(input));
    expect(input).toHaveProperty("value", "Sending an invoice");
    expect(space.exceptionAdds).toEqual([]);

    await waitFor(() => expect(history.state?.nehaSettingsSubpage?.depth).toBe(1));
    history.back();
    const discard = await within(document.body).findByRole("button", { name: "Discard" });
    flush(() => fireEvent.click(discard));
    await waitFor(() => expect(document.activeElement).toBe(navItem("approvals")));
    expect(within(getDialog()).queryByRole("region", { name: "Approvals" })).toBeNull();
    expect(space.exceptionAdds).toEqual([]);
  });

  it("opens every section it lists, with no dead panel", async () => {
    mountSettings({
      setup: (space) => {
        space.computersCapability.hosted_computers = true;
      },
    });
    await waitFor(() => getDialog());
    const names: [string, string][] = [
      ["Preferences", "preferences"],
      ["Models", "models"],
      ["Computers", "computers"],
      ["Channels", "channels"],
      ["Plugins", "plugins"],
      ["Automations", "automations"],
      ["Approvals", "approvals"],
      ["Vault", "vault"],
      ["Usage", "usage"],
      ["Members", "members"],
    ];
    for (const [name, id] of names) {
      flush(() => fireEvent.click(navItem(id)));
      await waitFor(() => {
        const pane = getPane(name);
        expect(pane.querySelector("h2")?.textContent).toBeTruthy();
      });
      expect(navItem(id).getAttribute("aria-current")).toBe("page");
    }
    expect(allNavItems()).toHaveLength(names.length);
  });

  it("groups the section list by the context each section serves", async () => {
    mountSettings({
      setup: (space) => {
        space.computersCapability.hosted_computers = true;
      },
    });
    const dialog = await waitFor(() => getDialog());
    const nav = within(dialog).getByRole("navigation", { name: "Settings sections" });
    const groups = Array.from(nav.children)
      .filter((group) => group.querySelector("button[data-section]") !== null)
      .map((group) => ({
        sections: Array.from(group.querySelectorAll("button[data-section]")).map((item) =>
          item.textContent?.trim(),
        ),
      }));
    expect(groups).toEqual([
      {
        sections: [
          "Preferences",
          "Models",
          "Computers",
          "Channels",
          "Plugins",
          "Automations",
          "Approvals",
          "Vault",
        ],
      },
      {
        sections: ["Usage", "Members & invitations"],
      },
    ]);
    // The two groups are a light separator, not titled headers.
    expect(nav.querySelector("h2, h3, h4")).toBeNull();
    expect(allNavItems()[0]?.textContent?.trim()).toBe("Preferences");
  });

  it("keeps the Personal Usage family filter after choosing Models or Computers", async () => {
    mountSettings({
      section: "usage",
      setup: (space) => {
        space.computersCapability.compute_supported = true;
        space.computersCapability.compute_rate_micro_usd_per_hour = 60_000;
      },
    });
    const dialog = await waitFor(() => getDialog());
    const chip = (label: string) => {
      const group = dialog.querySelector<HTMLElement>('[aria-label="Usage family"]');
      const found = [...(group?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find(
        (btn) => btn.textContent?.trim() === label,
      );
      if (!found) throw new Error(`no ${label} usage chip`);
      return found;
    };
    await waitFor(() => {
      const computers = chip("Computers");
      expect(computers.disabled).toBe(false);
      flush(() => fireEvent.click(computers));
      expect(chip("Computers").getAttribute("aria-pressed")).toBe("true");
    });
    expect(chip("All").getAttribute("aria-pressed")).toBe("false");
    await waitFor(() => {
      const models = chip("Models");
      expect(models.disabled).toBe(false);
      flush(() => fireEvent.click(models));
      expect(chip("Models").getAttribute("aria-pressed")).toBe("true");
    });
    expect(chip("Computers").getAttribute("aria-pressed")).toBe("false");
  });

  it("leaves Space Computers and Invitations out of a Member's list", async () => {
    const { space } = mountSettings({
      setup: (s) => {
        s.account.is_admin = false;
        s.account.role = "member";
        s.users = s.users.map((user) =>
          user.id === s.account.id ? { ...user, role: "member" } : user,
        );
      },
    });
    const dialog = await waitFor(() => getDialog());
    const nav = within(dialog).getByRole("navigation", { name: "Settings sections" });
    const groups = Array.from(nav.children).filter(
      (group) => group.querySelector("button[data-section]") !== null,
    );
    expect(groups).toHaveLength(2);
    expect(allNavItems()).toHaveLength(10);
    expect(
      Array.from(groups[1]?.querySelectorAll("button[data-section]") ?? []).map((item) =>
        item.textContent?.trim(),
      ),
    ).toEqual(["Usage", "Members"]);
    expect(nav.querySelector('[data-section="space-usage"]')).toBeNull();
    expect(nav.querySelector('[data-section="space-computers"]')).toBeNull();
    expect(nav.querySelector('[data-section="invitations"]')).toBeNull();

    flush(() => fireEvent.click(navItem("computers")));
    await waitFor(() => expect(getPane("Computers").textContent).toBeTruthy());
    expect(dialog.querySelector('fieldset[aria-label="Computers shown"]')).toBeNull();
    expect(space.asked).not.toContain("computer_admin_inventory");
  });

  it("saves changed concurrency limits in Preferences and shows the calm in-flight note", async () => {
    const { space } = mountSettings({
      section: "preferences",
      setup: (s) => {
        s.limitsUsage = {
          running_main: 3,
          queued_main: 0,
          running_subagents: 0,
          queued_subagents: 0,
          active_automations: 0,
        };
      },
    });
    const dialog = within(await waitFor(() => getDialog()));
    const label = await waitFor(() => dialog.getByText("Concurrency limits"));
    const trigger = label.closest("summary");
    if (!trigger) throw new Error("no concurrency summary");
    expect(trigger.textContent).toContain("3 chats per Bot · 3 automations");

    flush(() => fireEvent.click(trigger));
    const change = await dialog.findByRole("button", { name: "Change" });
    await waitFor(() => expect(change).toHaveProperty("disabled", false));
    flush(() => fireEvent.click(change));
    const runs = await dialog.findByRole<HTMLInputElement>("spinbutton", {
      name: "Concurrent chats per Bot",
    });
    flush(() => fireEvent.input(runs, { target: { value: "2" } }));
    flush(() => fireEvent.click(dialog.getByRole("button", { name: "Save" })));

    await waitFor(() =>
      expect(space.spaceLimitsUpdates).toEqual([{ max_concurrent_runs_per_bot: 2 }]),
    );
    await waitFor(() =>
      expect(
        dialog.getByText(
          "Saved. Work already in progress will finish; the new limits apply to future requests.",
        ),
      ).toBeTruthy(),
    );
    expect(dialog.queryByRole("spinbutton", { name: "Concurrent chats per Bot" })).toBeNull();
    await waitFor(() => expect(trigger.textContent).toContain("2 chats per Bot · 3 automations"));
  });

  it("keeps the concurrency editor and draft when the Space refuses the save", async () => {
    const refusal = "max_concurrent_runs_per_bot cannot exceed the platform limit of 5";
    const { space } = mountSettings({
      section: "preferences",
      setup: (s) => {
        s.refuse.space_limits_update = new ProtocolError("invalid_argument", refusal);
      },
    });
    const dialog = within(await waitFor(() => getDialog()));
    const label = await waitFor(() => dialog.getByText("Concurrency limits"));
    const trigger = label.closest("summary");
    if (!trigger) throw new Error("no concurrency summary");
    flush(() => fireEvent.click(trigger));
    const change = await dialog.findByRole("button", { name: "Change" });
    await waitFor(() => expect(change).toHaveProperty("disabled", false));
    flush(() => fireEvent.click(change));
    const runs = await dialog.findByRole<HTMLInputElement>("spinbutton", {
      name: "Concurrent chats per Bot",
    });
    flush(() => fireEvent.input(runs, { target: { value: "6" } }));
    flush(() => fireEvent.click(dialog.getByRole("button", { name: "Save" })));

    await waitFor(() => expect(dialog.getByText(refusal)).toBeTruthy());
    expect(
      dialog.getByRole<HTMLInputElement>("spinbutton", { name: "Concurrent chats per Bot" }).value,
    ).toBe("6");
    expect(space.spaceLimitsUpdates).toEqual([]);
  });

  it("exits only the concurrency editor on Escape and leaves the Settings dialog open", async () => {
    mountSettings({ section: "preferences" });
    const dialog = within(await waitFor(() => getDialog()));
    const label = await waitFor(() => dialog.getByText("Concurrency limits"));
    const trigger = label.closest("summary");
    if (!trigger) throw new Error("no concurrency summary");
    flush(() => fireEvent.click(trigger));
    const change = await dialog.findByRole("button", { name: "Change" });
    await waitFor(() => expect(change).toHaveProperty("disabled", false));
    flush(() => fireEvent.click(change));
    await dialog.findByRole("spinbutton", { name: "Concurrent chats per Bot" });

    (document.activeElement as HTMLElement).blur();
    expect(document.activeElement).toBe(document.body);
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() =>
      expect(dialog.queryByRole("spinbutton", { name: "Concurrent chats per Bot" })).toBeNull(),
    );
    expect(within(document.body).queryByRole("dialog")).toBeTruthy();
    await waitFor(() =>
      expect(document.activeElement).toBe(dialog.getByRole("button", { name: "Change" })),
    );

    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(within(document.body).queryByRole("dialog")).toBeNull());
  });
});
