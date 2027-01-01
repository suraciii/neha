import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { type ComponentProps, createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account, Computer } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import {
  clearComputerAddRequest,
  clearComputerDetailRequest,
  requestComputerAdd,
  requestComputerDetail,
} from "../model/route";
import ComputersWorkbench from "./ComputersWorkbench";
import type { SettingsSectionHead } from "./SettingsDialog";
import {
  createComputersSectionState,
  createSpaceComputersSectionState,
} from "./settings/sectionState";

type Props = ComponentProps<typeof ComputersWorkbench>;

const capability = {
  hosted_computers: true,
  limit: 3,
  used: 1,
  space_limit: 5,
  space_used: 1,
  always_on: false,
};

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };

function makeComputer(overrides: Partial<Computer> = {}): Computer {
  return {
    id: "c1",
    owner: "u1",
    kind: "hosted",
    online: true,
    working_dir: "/workspace/work",
    name: "Work",
    sharing: "exclusive",
    space: false,
    screen: true,
    app_control: false,
    permissions: [],
    asleep: false,
    starting: false,
    supports_grants: true,
    supports_full_access: true,
    supports_cwd: true,
    path_style: "posix",
    sandboxed: true,
    ...overrides,
  };
}

function defaults(overrides: Partial<Props> = {}): Props {
  return {
    shown: true,
    state: createComputersSectionState(),
    computers: [],
    bots: [],
    account,
    computersCapability: { ...capability },
    status: "ready",
    onRefresh: async () => {},
    busy: false,
    onCreate: async () => true,
    onRename: async () => true,
    onOpenDesktop: () => {},
    onWake: async () => true,
    onStop: async () => true,
    onDelete: async () => true,
    onShare: async () => true,
    onReset: async () => true,
    onSetExecutionPolicy: async () => true,
    onSetComputerUpdatePolicy: async () => true,
    onApplyComputerUpdate: async () => null,
    onReadComputer: async () => null,
    onSetWorkspace: async () => ({ ok: true }),
    onSetBackgroundLimit: async () => ({ ok: true }),
    onGetMcpConfig: async () => ({ servers: [] }),
    onSetMcpConfig: async () => ({ servers: [] }),
    onSetScreenGeometry: async () => true,
    onRunningProcesses: async () => 0,
    onWatchProcessChanges: () => () => {},
    onAdd: async () => "c1",
    onRevoke: async () => true,
    onGrantBot: async () => true,
    onRevokeBotGrant: async () => true,
    onProbeSsh: async () => null,
    onCreateSsh: async () => true,
    onUpdateSsh: async () => true,
    onCreatePairToken: async () => ({ token: "t".repeat(43), expires_in: 600 }),
    onStartSshUpgrade: async () => "job-1",
    onSshUpgradeStatus: async () => null,
    onNote: () => {},
    administers: true,
    hasSpaceComputers: true,
    computersHead: null,
    initialScope: undefined,
    spaceComputersState: createSpaceComputersSectionState(),
    adminComputers: [],
    adminComputersStatus: "ready",
    onRefreshAdminComputers: async () => {},
    onSetDesktopQuotas: async () => true,
    onStopAdminComputer: async () => true,
    ...overrides,
  };
}

function renderWorkbench(overrides: Partial<Props> = {}) {
  const props = defaults(overrides);
  const view = render(() => <ComputersWorkbench {...props} />);
  return { ...view, props };
}

function scopeSwitch(view: { container: HTMLElement }) {
  return view.container.querySelector<HTMLElement>(".settings-workbench__scope");
}

function press(element: Element) {
  fireEvent.click(element);
  flush();
}

beforeEach(() => {
  setLocale("en-US");
  clearComputerAddRequest();
  clearComputerDetailRequest();
});

afterEach(() => {
  cleanup();
  clearComputerAddRequest();
  clearComputerDetailRequest();
  vi.restoreAllMocks();
});

describe("ComputersWorkbench scope switch", () => {
  it("offers the switch only to an Admin of a Space with Hosted Computers", () => {
    const full = renderWorkbench();
    const group = within(full.getByRole("group", { name: "Computers shown" }));
    expect(group.getByRole("button", { name: "My computers" })).toBeTruthy();
    expect(group.getByRole("button", { name: "Hosted Computers" })).toBeTruthy();
    full.unmount();

    const solo = renderWorkbench({ soloLocal: true });
    expect(scopeSwitch(solo)).toBeNull();
    expect(solo.container.querySelector(".computers")).toBeTruthy();
    solo.unmount();

    const member = renderWorkbench({ administers: false });
    expect(scopeSwitch(member)).toBeNull();
    member.unmount();

    const noSpaceComputers = renderWorkbench({ hasSpaceComputers: false });
    expect(scopeSwitch(noSpaceComputers)).toBeNull();
    noSpaceComputers.unmount();
  });

  it("keeps a reader without the Space scope on Personal Computers", () => {
    const view = renderWorkbench({ initialScope: "space", administers: false });
    expect(scopeSwitch(view)).toBeNull();
    expect(view.container.querySelector(".computers")).toBeTruthy();
    expect(view.container.querySelector(".settings-space-computers")).toBeNull();
  });

  it("switches between the two lists and refreshes the Admin inventory on entry", async () => {
    const onRefreshAdminComputers = vi.fn(async () => {});
    const [head, setHead] = createSignal<SettingsSectionHead | null>(null);
    const view = renderWorkbench({
      onHead: setHead,
      computersHead: head(),
      onRefreshAdminComputers,
    });
    await waitFor(() => expect(head()?.action).toBeTruthy());
    expect(view.container.querySelector(".computers")).toBeTruthy();
    expect(view.container.querySelector(".settings-space-computers")).toBeNull();

    press(view.getByRole("button", { name: "Hosted Computers" }));
    await waitFor(() =>
      expect(view.container.querySelector(".settings-space-computers")).toBeTruthy(),
    );
    expect(onRefreshAdminComputers).toHaveBeenCalledTimes(1);
    expect(view.container.querySelector(".computers")).toBeNull();
    // The Personal head (its Add action and Back) is released with the pane.
    expect(head()).toBeNull();
    expect(
      view.getByRole("button", { name: "Hosted Computers" }).getAttribute("aria-pressed"),
    ).toBe("true");

    press(view.getByRole("button", { name: "My computers" }));
    await waitFor(() => expect(head()?.action).toBeTruthy());
    expect(view.container.querySelector(".computers")).toBeTruthy();
    expect(onRefreshAdminComputers).toHaveBeenCalledTimes(1);

    press(view.getByRole("button", { name: "Hosted Computers" }));
    await waitFor(() => expect(onRefreshAdminComputers).toHaveBeenCalledTimes(2));
  });

  it("hides the switch on a Computer's page and the add flow, and restores it on the list", async () => {
    const [head, setHead] = createSignal<SettingsSectionHead | null>(null);
    const props = defaults({
      computers: [makeComputer()],
      onHead: setHead,
    });
    // The head is a reactive prop in the dialog; mirror that here so the
    // switch follows the section's own declaration.
    const view = render(() => <ComputersWorkbench {...props} computersHead={head()} />);
    await waitFor(() => expect(head()?.action).toBeTruthy());
    expect(scopeSwitch(view)).toBeTruthy();

    press(view.container.querySelector(".computers-row") as HTMLButtonElement);
    await waitFor(() => expect(view.container.querySelector(".computers-detail")).toBeTruthy());
    await waitFor(() => expect(head()?.subpageDepth).toBe(1));
    expect(scopeSwitch(view)).toBeNull();

    // The dialog renders the page's Back from the head it was handed.
    const back = head()?.onBack;
    flush(() => back?.());
    await waitFor(() => expect(view.container.querySelector(".computers-row")).toBeTruthy());
    await waitFor(() => expect(head()?.action).toBeTruthy());
    expect(scopeSwitch(view)).toBeTruthy();

    // The head action is not rendered in this harness; request the same page
    // through the route so the section opens its add flow.
    flush(() => requestComputerAdd());
    await waitFor(() => expect(view.container.querySelector(".computers-add")).toBeTruthy());
    expect(scopeSwitch(view)).toBeNull();
  });

  it("returns to Personal when another surface requests the add flow or a Computer", async () => {
    const onRefreshAdminComputers = vi.fn(async () => {});
    const [head, setHead] = createSignal<SettingsSectionHead | null>(null);
    const view = renderWorkbench({
      computers: [makeComputer()],
      initialScope: "space",
      onHead: setHead,
      computersHead: head(),
      onRefreshAdminComputers,
    });
    await waitFor(() =>
      expect(view.container.querySelector(".settings-space-computers")).toBeTruthy(),
    );
    // A direct Space address is read by the settings model, not the switch.
    expect(onRefreshAdminComputers).not.toHaveBeenCalled();

    flush(() => requestComputerAdd());
    await waitFor(() => expect(view.container.querySelector(".computers-add")).toBeTruthy());
    expect(view.container.querySelector(".computers")).toBeTruthy();
    expect(view.container.querySelector(".settings-space-computers")).toBeNull();
    await waitFor(() => expect(head()?.subpageDepth).toBe(1));

    flush(() => head()?.onBack?.());
    await waitFor(() => expect(view.container.querySelector(".computers-add")).toBeNull());
    await waitFor(() => expect(head()?.action).toBeTruthy());

    press(view.getByRole("button", { name: "Hosted Computers" }));
    await waitFor(() =>
      expect(view.container.querySelector(".settings-space-computers")).toBeTruthy(),
    );
    expect(onRefreshAdminComputers).toHaveBeenCalledTimes(1);

    flush(() => requestComputerDetail("c1"));
    await waitFor(() => expect(view.container.querySelector(".computers-detail")).toBeTruthy());
    await waitFor(() => expect(head()?.subpageDepth).toBe(1));
    expect(view.container.querySelector(".settings-space-computers")).toBeNull();
    expect(onRefreshAdminComputers).toHaveBeenCalledTimes(1);
  });

  it("disarms pending confirmations on both lists when the scope changes", async () => {
    const state = createComputersSectionState();
    const spaceComputersState = createSpaceComputersSectionState();
    state.setArmedReset("c1");
    state.setArmedDesktopDelete("c2");
    state.setArmedDesktopStop("c3");
    state.setArmedComputerRevoke("c4");
    state.setArmedBotGrantRevoke({ computer: "c5", bot: "b1" });
    state.setArmedSshDelete("c6");
    spaceComputersState.setArmedAdminStop("a1");
    const view = renderWorkbench({ state, spaceComputersState });

    press(view.getByRole("button", { name: "Hosted Computers" }));
    await waitFor(() =>
      expect(view.container.querySelector(".settings-space-computers")).toBeTruthy(),
    );
    expect(state.armedReset()).toBeNull();
    expect(state.armedDesktopDelete()).toBeNull();
    expect(state.armedDesktopStop()).toBeNull();
    expect(state.armedComputerRevoke()).toBeNull();
    expect(state.armedBotGrantRevoke()).toBeNull();
    expect(state.armedSshDelete()).toBeNull();
    expect(spaceComputersState.armedAdminStop()).toBeNull();

    // A Space confirmation armed after the switch is released on the way back.
    spaceComputersState.setArmedAdminStop("a1");
    press(view.getByRole("button", { name: "My computers" }));
    await waitFor(() => expect(view.container.querySelector(".computers")).toBeTruthy());
    expect(spaceComputersState.armedAdminStop()).toBeNull();
  });
});
