import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush, Show } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Computer,
  ComputerMcpConfigResult,
  ComputerMcpServerConfig,
  ComputerMcpTestResult,
  McpServerInfo,
  SshUpgradeJob,
} from "@/shared/api";
import { ApiError } from "@/shared/http";
import { type MessageKey, setLocale } from "@/shared/i18n";
import { clearComputerMcpDraftRequest, requestComputerMcpDraft } from "../../../model/route";
import ComputerInfoSection from "./ComputerInfoSection";
import ComputerPermissionSection from "./ComputerPermissionSection";
import ComputerRuntimeSection, { ComputerPolicySection } from "./ComputerRuntimeSection";
import ComputerWorkspaceSection from "./ComputerWorkspaceSection";
import SshUpgradeSection from "./SshUpgradeSection";
import type {
  PermissionDetailState,
  PolicyDraft,
  RuntimeDetailState,
  ScreenGeometryDraft,
  WorkspaceDetailState,
  WorkspaceDraft,
} from "./types";

afterEach(() => {
  clearComputerMcpDraftRequest();
  cleanup();
});
beforeEach(() => setLocale("en-US"));

function makeComputer(overrides: Partial<Computer> = {}): Computer {
  return {
    id: "c1",
    owner: "u1",
    kind: "local",
    online: true,
    working_dir: "/workspace/first",
    name: "Ada's machine",
    sharing: "exclusive",
    space: false,
    screen: true,
    app_control: false,
    permissions: [],
    asleep: false,
    starting: false,
    supports_grants: true,
    supports_full_access: false,
    supports_cwd: true,
    path_style: "posix",
    sandboxed: true,
    ...overrides,
  };
}

function createPermissionState(): PermissionDetailState {
  const [permissionBusy, setPermissionBusy] = createSignal<string | null>(null);
  const [permissionFeedback, setPermissionFeedback] = createSignal<string | null>(null);
  return { permissionBusy, setPermissionBusy, permissionFeedback, setPermissionFeedback };
}

function createWorkspaceState(): WorkspaceDetailState {
  const [workspaceDraft, setWorkspaceDraft] = createSignal<WorkspaceDraft | null>(null);
  const [workspaceError, setWorkspaceError] = createSignal<string | null>(null);
  const [workspaceSaving, setWorkspaceSaving] = createSignal(false);
  const [workspaceOpening, setWorkspaceOpening] = createSignal(false);
  const [workspaceOpenError, setWorkspaceOpenError] = createSignal<string | null>(null);
  return {
    workspaceDraft,
    setWorkspaceDraft,
    workspaceError,
    setWorkspaceError,
    workspaceSaving,
    setWorkspaceSaving,
    workspaceOpening,
    setWorkspaceOpening,
    workspaceOpenError,
    setWorkspaceOpenError,
  };
}

function createRuntimeState(): RuntimeDetailState {
  const [policyDraft, setPolicyDraft] = createSignal<PolicyDraft | null>(null);
  const [policyError, setPolicyError] = createSignal<string | null>(null);
  const [screenGeometryDraft, setScreenGeometryDraft] = createSignal<ScreenGeometryDraft | null>(
    null,
  );
  return {
    policyDraft,
    setPolicyDraft,
    policyError,
    setPolicyError,
    screenGeometryDraft,
    setScreenGeometryDraft,
  };
}

// The Computer detail sections receive one Computer object from the section's
// detail page. A refreshed record replaces that object: the view must follow
// the new record in place, keeping an open fold or a focused field instead of
// freezing the first object or remounting the subtree.
describe("Computer detail sections", () => {
  it("updates device permissions in place while the device panel stays open", () => {
    const [computer, setComputer] = createSignal(
      makeComputer({
        permissions: [
          { kind: "accessibility", state: "denied" },
          { kind: "screen_recording", state: "unknown" },
        ],
      }),
    );
    const [openDevice, setOpenDevice] = createSignal<string | null>(null);
    const permission = createPermissionState();
    const view = render(() => (
      <ComputerPermissionSection
        computer={computer()}
        openDevice={openDevice}
        onToggleDevice={(id) => setOpenDevice((current) => (current === id ? null : id))}
        selectedId={() => "c1"}
        permission={permission}
        onRequestPermission={async () => "Permission guidance opened"}
      />
    ));

    const trigger = view.container.querySelector<HTMLButtonElement>(".computer-device__permission");
    if (!trigger) throw new Error("no device permission trigger");
    expect(trigger.textContent).toContain("Some permissions denied");

    fireEvent.click(trigger);
    flush();
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    const detail = view.container.querySelector(".computer-device__permission-detail");
    if (!detail) throw new Error("no device permission detail");
    expect(detail.textContent).toContain("Accessibility · Denied");

    setComputer(
      makeComputer({
        permissions: [
          { kind: "accessibility", state: "granted" },
          { kind: "screen_recording", state: "granted" },
        ],
      }),
    );
    flush();

    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    expect(view.container.querySelector(".computer-device__permission-detail")).toBe(detail);
    expect(trigger.textContent).toContain("2 permissions granted");
    expect(detail.textContent).toContain("Accessibility · Granted");
    expect(detail.textContent).toContain("Screen Recording · Granted");
  });

  it("still shows the single denied permission and guidance buttons when sandboxed", () => {
    const [openDevice, setOpenDevice] = createSignal<string | null>("c1");
    const permission = createPermissionState();
    const view = render(() => (
      <ComputerPermissionSection
        computer={makeComputer({
          sandboxed: true,
          permissions: [{ kind: "accessibility", state: "denied" }],
        })}
        openDevice={openDevice}
        onToggleDevice={setOpenDevice}
        selectedId={() => "c1"}
        permission={permission}
        onRequestPermission={async () => "Opened"}
      />
    ));
    const detail = view.container.querySelector(".computer-device__permission-detail");
    expect(detail?.textContent).toContain("Accessibility · Denied");
    expect(within(view.container).getByRole("button", { name: "Request permission" })).toBeTruthy();
    expect(within(view.container).getByRole("button", { name: "Open settings" })).toBeTruthy();
  });

  it("shows a Windows desktop session without permission buttons or denied wording", () => {
    const locked = render(() => (
      <ComputerPermissionSection
        computer={makeComputer({
          path_style: "windows",
          sandboxed: false,
          permissions: [{ kind: "accessibility", state: "denied" }],
        })}
        openDevice={() => "c1"}
        onToggleDevice={() => {}}
        selectedId={() => "c1"}
        permission={createPermissionState()}
        onRequestPermission={async () => "Opened"}
      />
    ));
    const trigger = within(locked.container).getByRole("button", { name: /Device permissions/ });
    expect(trigger.textContent).toContain("Desktop session · Locked");
    expect(trigger.textContent).not.toContain("Some permissions denied");
    expect(trigger.textContent).not.toContain("Runs as your user");
    expect(locked.container.textContent).toContain("Desktop session · Locked");
    expect(locked.container.textContent).toContain(
      "The desktop is locked or inactive; commands and files still work.",
    );
    expect(locked.container.textContent).toContain(
      "This Computer runs Bots as your own user, so a Bot can read what you can read.",
    );
    expect(
      within(locked.container).queryByRole("button", { name: "Request permission" }),
    ).toBeNull();
    expect(within(locked.container).queryByRole("button", { name: "Open settings" })).toBeNull();
    locked.unmount();

    const unlocked = render(() => (
      <ComputerPermissionSection
        computer={makeComputer({
          path_style: "windows",
          permissions: [{ kind: "desktop_session", state: "unlocked" }],
        })}
        openDevice={() => "c1"}
        onToggleDevice={() => {}}
        selectedId={() => "c1"}
        permission={createPermissionState()}
        onRequestPermission={async () => "Opened"}
      />
    ));
    expect(
      within(unlocked.container).getByRole("button", { name: /Device permissions/ }).textContent,
    ).toContain("Desktop session · Active");
    expect(unlocked.container.textContent).not.toContain("The desktop is locked or inactive");
  });

  it("shows active local power tiers read-only in the device permissions detail", () => {
    const view = render(() => (
      <ComputerPermissionSection
        computer={makeComputer({
          path_style: "windows",
          sandboxed: false,
          permissions: [{ kind: "desktop_session", state: "unlocked" }],
          desktop_power: { keep_awake: true, prevent_auto_lock: true },
        })}
        openDevice={() => "c1"}
        onToggleDevice={() => {}}
        selectedId={() => "c1"}
        permission={createPermissionState()}
        onRequestPermission={async () => "Opened"}
      />
    ));
    expect(view.container.textContent).toContain("Keep awake · On");
    expect(view.container.textContent).toContain("Prevent auto-lock · On");
    expect(within(view.container).queryByRole("switch", { name: /Keep awake/ })).toBeNull();
    expect(within(view.container).queryByRole("switch", { name: /Prevent auto-lock/ })).toBeNull();
  });

  it("shows app foreground policy without OS permission rows when local app control is enabled", async () => {
    const [computer, setComputer] = createSignal(makeComputer({ permissions: [] }));
    const onSetAppForegroundPolicy = vi.fn(async () => true);
    const view = render(() => (
      <ComputerPermissionSection
        computer={computer()}
        openDevice={() => "c1"}
        onToggleDevice={() => {}}
        selectedId={() => "c1"}
        permission={createPermissionState()}
        localAppControlEnabled
        onSetAppForegroundPolicy={onSetAppForegroundPolicy}
      />
    ));
    const policy = view.getByRole("switch", {
      name: "Prefer the background and ask before bringing an app to the front",
    }) as HTMLInputElement;
    expect(policy.checked).toBe(true);
    expect(view.queryByText("Allowed apps")).toBeNull();

    flush(() => fireEvent.click(policy));
    await waitFor(() => expect(onSetAppForegroundPolicy).toHaveBeenCalledWith(computer(), false));
    setComputer(makeComputer({ permissions: [], require_foreground_consent: false }));
    flush();
    expect(policy.checked).toBe(false);
    expect(view.getByText("May take focus without asking")).toBeTruthy();
  });

  it("hides app foreground policy when local app control is disabled and no app grants exist", () => {
    const view = render(() => (
      <ComputerPermissionSection
        computer={makeComputer({ permissions: [], app_grants: [] })}
        openDevice={() => "c1"}
        onToggleDevice={() => {}}
        selectedId={() => "c1"}
        permission={createPermissionState()}
        localAppControlEnabled={false}
      />
    ));
    expect(
      view.queryByRole("switch", {
        name: "Prefer the background and ask before bringing an app to the front",
      }),
    ).toBeNull();
  });

  it("lists app grant states and confirms revocation inline", async () => {
    const onRevokeAppGrant = vi.fn(async () => true);
    const view = render(() => (
      <ComputerPermissionSection
        computer={makeComputer({
          permissions: [],
          app_grants: [
            {
              app_id: "com.apple.Safari",
              app_name: "Safari",
              allow_foreground: false,
              granted_at: "2026-01-01T00:00:00.000Z",
            },
            {
              app_id: "com.google.Chrome",
              app_name: "Chrome",
              allow_foreground: true,
              granted_at: "2026-01-01T00:00:00.000Z",
            },
          ],
        })}
        openDevice={() => "c1"}
        onToggleDevice={() => {}}
        selectedId={() => "c1"}
        permission={createPermissionState()}
        onRevokeAppGrant={onRevokeAppGrant}
      />
    ));
    expect(view.getByRole("heading", { name: "Allowed apps" })).toBeTruthy();
    expect(view.getByText("Safari")).toBeTruthy();
    expect(view.getByText("Chrome")).toBeTruthy();
    expect(view.getByText("Runs in the background")).toBeTruthy();
    expect(view.getByText("May come to the front")).toBeTruthy();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Revoke Safari's app access" })));
    expect(
      view.getByText("Revoke Safari's access? Neha will ask before operating this app again."),
    ).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Revoke" })));
    await waitFor(() =>
      expect(onRevokeAppGrant).toHaveBeenCalledWith(
        expect.objectContaining({ id: "c1" }),
        "com.apple.Safari",
      ),
    );
    await waitFor(() => expect(view.queryByRole("button", { name: "Revoke" })).toBeNull());
  });

  it("keeps the recorded app policy and shows an inline error when a write fails", async () => {
    const view = render(() => (
      <ComputerPermissionSection
        computer={makeComputer({ permissions: [], require_foreground_consent: true })}
        openDevice={() => "c1"}
        onToggleDevice={() => {}}
        selectedId={() => "c1"}
        permission={createPermissionState()}
        localAppControlEnabled
        onSetAppForegroundPolicy={async () => false}
      />
    ));
    const policy = view.getByRole("switch", {
      name: "Prefer the background and ask before bringing an app to the front",
    }) as HTMLInputElement;
    flush(() => fireEvent.click(policy));
    await waitFor(() => expect(view.getByRole("alert")).toBeTruthy());
    expect(view.getByRole("alert").textContent).toBe(
      "The app access change was not saved. Try again.",
    );
    expect(policy.checked).toBe(true);
    expect(policy.disabled).toBe(false);
  });

  it("clears policyDraft and reports an error when onSetExecutionPolicy rejects", async () => {
    const runtime = createRuntimeState();
    const view = render(() => (
      <ComputerPolicySection
        computer={makeComputer({ kind: "local", execution_policy: "ask_first" })}
        computerName="Studio"
        busy={false}
        runtime={runtime}
        onSetExecutionPolicy={async () => {
          throw new Error("network down");
        }}
        onNote={() => {}}
      />
    ));
    const summary = view.container.querySelector<HTMLElement>(".computer-policy > summary");
    if (!summary) throw new Error("no policy summary");
    flush(() => fireEvent.click(summary));
    const allow = view.container.querySelector<HTMLInputElement>('input[value="allow"]');
    if (!allow) throw new Error("no allow radio");
    flush(() => fireEvent.click(allow));
    await waitFor(() => expect(view.getByRole("alert")).toBeTruthy());
    expect(runtime.policyDraft()).toBeNull();
    expect(allow.disabled).toBe(false);
  });

  it("clears workspaceSaving even when the Advanced fold unmounts mid-save", async () => {
    let resolveSave!: (outcome: { ok: true }) => void;
    const workspace = createWorkspaceState();
    const [open, setOpen] = createSignal(true);
    const computer = makeComputer({ working_dir: "/workspace/first" });
    const view = render(() => (
      <Show when={open()}>
        <ComputerWorkspaceSection
          computer={computer}
          busy={false}
          accountId="u1"
          computers={[computer]}
          canOpenWorkspace={false}
          selectedId={() => "c1"}
          workspace={workspace}
          onSetWorkspace={() =>
            new Promise((resolve) => {
              resolveSave = resolve;
            })
          }
          onNote={() => {}}
        />
      </Show>
    ));

    fireEvent.click(view.getByRole("button", { name: "Change" }));
    flush();
    const input = view.container.querySelector<HTMLInputElement>(
      'input[name="computer_workspace"]',
    );
    if (!input) throw new Error("no workspace input");
    flush(() => fireEvent.input(input, { target: { value: "/workspace/next" } }));
    const save = view.getByRole("button", { name: "Save" }) as HTMLButtonElement;
    expect(save.disabled).toBe(false);
    const form = input.closest("form");
    if (!form) throw new Error("no workspace form");
    flush(() => fireEvent.submit(form));
    expect(workspace.workspaceSaving()).toBe(true);

    // Collapsing Advanced unmounts the workspace section before the write settles.
    flush(() => setOpen(false));
    resolveSave({ ok: true });
    await waitFor(() => expect(workspace.workspaceSaving()).toBe(false));
    expect(workspace.workspaceDraft()).toBeNull();
  });

  it("keeps the workspace editor mounted and focused when the Computer changes", () => {
    const [computer, setComputer] = createSignal(makeComputer({ working_dir: "/workspace/first" }));
    const workspace = createWorkspaceState();
    const view = render(() => (
      <ComputerWorkspaceSection
        computer={computer()}
        busy={false}
        accountId="u1"
        computers={[computer()]}
        canOpenWorkspace={false}
        selectedId={() => "c1"}
        workspace={workspace}
        onSetWorkspace={async () => ({ ok: true })}
        onNote={() => {}}
      />
    ));

    fireEvent.click(view.getByRole("button", { name: "Change" }));
    flush();
    const input = view.container.querySelector<HTMLInputElement>(
      'input[name="computer_workspace"]',
    );
    if (!input) throw new Error("no workspace field");
    input.focus();
    expect(document.activeElement).toBe(input);

    setComputer(makeComputer({ working_dir: "/workspace/second", online: false }));
    flush();

    expect(view.container.querySelector('input[name="computer_workspace"]')).toBe(input);
    expect(document.activeElement).toBe(input);
    expect(view.container.textContent).toContain(
      "You can change this when the computer is online.",
    );

    fireEvent.click(view.getByRole("button", { name: "Cancel" }));
    flush();
    expect(view.container.querySelector(".computer-working-dir__path")?.textContent).toBe(
      "/workspace/second",
    );
  });

  it("updates Computer facts and MCP servers without closing the open details fold", () => {
    const [computer, setComputer] = createSignal(
      makeComputer({
        kind: "hosted",
        working_dir: "/srv/one",
        mcp_servers: [{ name: "alpha", state: "idle", tool_count: 2 }],
      }),
    );
    const view = render(() => <ComputerInfoSection computer={computer()} />);
    const details = view.container.querySelector("details");
    const summary = view.container.querySelector("summary");
    if (!details || !summary) throw new Error("no details fold");
    fireEvent.click(summary);
    flush();
    expect(details.open).toBe(true);
    expect(view.container.textContent).toContain("/srv/one");
    expect(view.container.textContent).toContain("alpha");

    setComputer(
      makeComputer({
        kind: "hosted",
        working_dir: "/srv/two",
        mcp_servers: [{ name: "beta", state: "failed", tool_count: 1 }],
        mcp_error: "bad config",
      }),
    );
    flush();

    expect(view.container.querySelector("details")).toBe(details);
    expect(details.open).toBe(true);
    expect(summary.getAttribute("aria-expanded")).toBe("true");
    expect(view.container.textContent).toContain("/srv/two");
    expect(view.container.textContent).toContain("beta");
    expect(view.container.textContent).toContain(
      "The Computer's MCP configuration was refused: bad config",
    );
    expect(view.container.textContent).not.toContain("mcp.json");
  });

  it("updates execution policy and screen size controls in place", () => {
    const [computer, setComputer] = createSignal(makeComputer({ execution_policy: "ask_first" }));
    const runtime = createRuntimeState();
    const view = render(() => (
      <ComputerRuntimeSection
        computer={computer()}
        busy={false}
        runtime={runtime}
        onSetScreenGeometry={async () => true}
        onSetExecutionPolicy={async () => true}
        onNote={() => {}}
      />
    ));

    openPolicy(view.container);
    const chosenPolicies = () =>
      Array.from(
        view.container.querySelectorAll<HTMLInputElement>(
          'input[name="computer_execution_policy_c1"]',
        ),
      )
        .filter((input) => input.checked)
        .map((input) => input.value);
    const pressedScreens = () =>
      Array.from(view.container.querySelectorAll<HTMLButtonElement>(".segmented__item"))
        .filter((button) => button.getAttribute("aria-pressed") === "true")
        .map((button) => button.dataset.value);
    expect(chosenPolicies()).toEqual(["ask_first"]);
    const group = view.container.querySelector('[role="radiogroup"]');

    setComputer(makeComputer({ execution_policy: "allow" }));
    flush();
    expect(chosenPolicies()).toEqual(["allow"]);
    expect(view.container.querySelector('[role="radiogroup"]')).toBe(group);

    setComputer(makeComputer({ kind: "hosted", screen: true, screen_geometry: "standard" }));
    flush();
    expect(pressedScreens()).toEqual(["standard"]);

    setComputer(makeComputer({ kind: "hosted", screen: true, screen_geometry: "hd" }));
    flush();
    expect(pressedScreens()).toEqual(["hd"]);
  });

  // Both folds on a Computer's page wear one row: a quiet icon, its label
  // beside it, then the value at the far end. The Preferences fold row spreads
  // its blocks apart, so a page fold that borrowed it would push the icon and
  // label to opposite ends of a 700px line.
  it("keeps the icon and label together on both of the page's folds", () => {
    const runtime = createRuntimeState();
    const view = render(() => (
      <>
        <ComputerRuntimeSection
          computer={makeComputer({ kind: "local", execution_policy: "ask_first" })}
          busy={false}
          runtime={runtime}
          onSetScreenGeometry={async () => true}
          onSetExecutionPolicy={async () => true}
          onNote={() => {}}
        />
        <ComputerInfoSection
          computer={makeComputer({
            kind: "local",
            working_dir: "/workspace/work",
            mcp_servers: [],
          })}
          accountId="u1"
          busy={false}
          hasWorkspace={true}
          workspace={<span>Directory</span>}
        />
      </>
    ));
    const rowOf = (selector: string) => {
      const fold = view.container.querySelector<HTMLElement>(selector);
      const trigger = fold?.querySelector<HTMLElement>(".disclosure__trigger");
      if (!trigger) throw new Error(`no ${selector} trigger`);
      return trigger;
    };
    for (const selector of ["details.computer-policy", "details.computer-advanced"]) {
      const trigger = rowOf(selector);
      const summary = trigger.querySelector<HTMLElement>(".disclosure__summary");
      if (!summary) throw new Error("no fold summary");
      const children = [...summary.children];
      // Icon first, its label immediately after it: nothing may sit between.
      expect(children[0]?.classList.contains("computer-fold__icon")).toBe(true);
      expect(children[1]?.classList.contains("computer-fold__label")).toBe(true);
      // The value, where a fold has one, is the last block before the chevron.
      const value = summary.querySelector(".computer-fold__value");
      if (value) expect(children.at(-1)).toBe(value);
      // The Preferences row would have spread these blocks apart.
      expect(summary.classList.contains("settings-fold__summary")).toBe(false);
    }
    // The closed policy row still states the confirmed value.
    expect(rowOf("details.computer-policy").textContent).toContain("Ask once");
  });

  it("offers an SSH Computer only Run directly and Ask every time", () => {
    const [computer, setComputer] = createSignal(
      makeComputer({ kind: "ssh", execution_policy: "allow" }),
    );
    const runtime = createRuntimeState();
    const view = render(() => (
      <ComputerRuntimeSection
        computer={computer()}
        busy={false}
        runtime={runtime}
        onSetScreenGeometry={async () => true}
        onSetExecutionPolicy={async () => true}
        onNote={() => {}}
      />
    ));
    openPolicy(view.container);
    const policyInputs = () =>
      Array.from(
        view.container.querySelectorAll<HTMLInputElement>(
          'input[name="computer_execution_policy_c1"]',
        ),
      );
    const chosenPolicies = () =>
      policyInputs()
        .filter((input) => input.checked)
        .map((input) => input.value);

    expect(policyInputs().map((input) => input.value)).toEqual(["allow", "ask_every"]);
    expect(chosenPolicies()).toEqual(["allow"]);
    expect(view.container.textContent).not.toContain("Ask once");

    // An SSH record without a policy, or one carrying the Local-only Ask once
    // value, reads as Ask every time and never offers Ask once.
    setComputer(makeComputer({ kind: "ssh" }));
    flush();
    expect(policyInputs().map((input) => input.value)).toEqual(["allow", "ask_every"]);
    expect(chosenPolicies()).toEqual(["ask_every"]);

    setComputer(makeComputer({ kind: "ssh", execution_policy: "ask_first" }));
    flush();
    expect(policyInputs().map((input) => input.value)).toEqual(["allow", "ask_every"]);
    expect(chosenPolicies()).toEqual(["ask_every"]);
    expect(view.container.textContent).not.toContain("Ask once");
    expect(view.container.textContent).toContain("Ask every time");
  });
});

function renderInfo(
  initial: Computer,
  options: {
    accountId?: string;
    computeSupported?: boolean;
    onGetMcpConfig?: (computer: Computer) => Promise<ComputerMcpConfigResult>;
    onSetMcpConfig?: (
      computer: Computer,
      servers: ComputerMcpServerConfig[],
    ) => Promise<ComputerMcpConfigResult>;
    onTestMcp?: (computer: Computer, server: string) => Promise<ComputerMcpTestResult>;
  } = {},
) {
  const [computer, setComputer] = createSignal(initial);
  const onGetMcpConfig = options.onGetMcpConfig ?? (async () => ({ servers: [] }));
  const onSetMcpConfig = options.onSetMcpConfig ?? (async () => ({ servers: [] }));
  const view = render(() => (
    <ComputerInfoSection
      computer={computer()}
      accountId={options.accountId ?? "u1"}
      busy={false}
      computeSupported={options.computeSupported ?? false}
      onGetMcpConfig={onGetMcpConfig}
      onSetMcpConfig={onSetMcpConfig}
      onTestMcp={options.onTestMcp}
    />
  ));
  return { view, computer, setComputer, onGetMcpConfig, onSetMcpConfig };
}

const alphaConfig: ComputerMcpServerConfig = {
  name: "alpha",
  command: "node",
  args: ["server.js"],
  env: { TOKEN: "secret" },
  cwd: "/srv/alpha",
  idle_timeout_secs: 900,
  startup_timeout_secs: 30,
  call_timeout_secs: 120,
};

const betaConfig: ComputerMcpServerConfig = {
  name: "beta",
  command: "uvx",
  args: ["mcp-beta"],
  env: { BETA: "1" },
  cwd: "/srv/beta",
  idle_timeout_secs: 600,
  startup_timeout_secs: 45,
  call_timeout_secs: 90,
};

function openAdvanced(container: HTMLElement) {
  const summary = container.querySelector<HTMLElement>(".computer-advanced > summary");
  if (!summary) throw new Error("no Advanced fold");
  fireEvent.click(summary);
  flush();
}

function openPolicy(container: HTMLElement) {
  const summary = container.querySelector<HTMLElement>("details.computer-policy > summary");
  if (!summary) throw new Error("no execution-policy fold");
  fireEvent.click(summary);
  flush();
}

function enter(element: Element | null, value: string) {
  if (!element) throw new Error("no field to type in");
  fireEvent.input(element, { target: { value } });
  flush();
}

describe("Computer MCP section", () => {
  it("keeps an unconfigured Computer's MCP servers folded behind Advanced", async () => {
    const onGetMcpConfig = vi.fn(async () => ({ servers: [] }));
    const unknown = renderInfo(makeComputer({ kind: "local", name: "Studio" }), { onGetMcpConfig });
    expect(unknown.view.container.querySelector(".computer-mcp")).toBeNull();
    // A closed fold must not read the machine's configuration at all: the
    // read belongs to the owner opening the editor, not to rendering a page.
    expect(onGetMcpConfig).not.toHaveBeenCalled();
    openAdvanced(unknown.view.container);
    expect(unknown.view.container.querySelector(".computer-mcp")).toBeTruthy();
    expect(onGetMcpConfig).not.toHaveBeenCalled();
    expect(unknown.view.container.querySelector(".computer-mcp__unknown")?.textContent).toContain(
      "Not reported",
    );
    expect(unknown.view.container.querySelector(".computer-mcp__empty")).toBeNull();
    cleanup();

    const empty = renderInfo(makeComputer({ kind: "local", name: "Studio", mcp_servers: [] }));
    expect(empty.view.container.querySelector(".computer-mcp")).toBeNull();
    openAdvanced(empty.view.container);
    expect(empty.view.container.querySelector(".computer-mcp__empty")?.textContent).toContain(
      "No Computer MCP servers are configured on this Computer.",
    );
    expect(empty.view.container.querySelector(".computer-mcp__unknown")).toBeNull();
  });

  it("shows a configured or refused MCP section on the first screen", () => {
    const configured = renderInfo(
      makeComputer({
        kind: "local",
        name: "Studio",
        mcp_servers: [{ name: "alpha", state: "running", tool_count: 2 }],
      }),
    );
    expect(configured.view.container.querySelector(".computer-mcp")).toBeTruthy();
    expect(configured.view.container.querySelector(".computer-advanced")).toBeTruthy();
    expect(configured.view.container.querySelector(".computer-mcp__row")?.textContent).toContain(
      "alpha",
    );
    cleanup();

    const refused = renderInfo(
      makeComputer({
        kind: "local",
        name: "Studio",
        mcp_servers: [],
        mcp_error:
          "mcp.json must be private to its owner (run `chmod 600 /home/ada/.neha/mcp.json`)",
      }),
    );
    expect(refused.view.container.querySelector(".computer-mcp")).toBeTruthy();
    const alert = refused.view.getByRole("alert");
    expect(alert.textContent).toBe(
      "The Computer's MCP configuration was refused: the MCP configuration must be private to its owner",
    );
    expect(refused.view.container.textContent).not.toContain("mcp.json");
    expect(refused.view.container.textContent).not.toContain("/home/ada");
    expect(refused.view.container.textContent).not.toContain("chmod");
    expect(refused.view.container.querySelector(".computer-mcp__empty")).toBeNull();
    expect(
      within(refused.view.container).getByRole("button", { name: "Edit configuration" }),
    ).toBeTruthy();
  });

  it("keeps an SSH Computer's facts behind Advanced and never offers it MCP", () => {
    const ssh = renderInfo(
      makeComputer({
        kind: "ssh",
        name: "Build",
        working_dir: "/srv/app",
        mcp_servers: [{ name: "alpha", state: "idle" }],
      }),
    );
    expect(ssh.view.container.querySelector(".computer-mcp")).toBeNull();
    const summary = ssh.view.container.querySelector<HTMLElement>(".computer-advanced > summary");
    if (!summary) throw new Error("no Advanced fold");
    fireEvent.click(summary);
    flush();
    expect(ssh.view.container.textContent).toContain("/srv/app");
    expect(ssh.view.container.textContent).toContain("Read-write");
  });

  it("cleans a bracketed configuration path and timeout file name from a refusal", () => {
    const refused = renderInfo(
      makeComputer({
        kind: "local",
        name: "Studio",
        mcp_servers: [],
        mcp_error:
          "<computer_home>/mcp-timeouts.json is not valid Computer MCP timeout configuration: expected value",
      }),
    );
    const alert = refused.view.getByRole("alert");
    expect(alert.textContent).toBe(
      "The Computer's MCP configuration was refused: the MCP configuration is not valid Computer MCP timeout configuration: expected value",
    );
    expect(refused.view.container.textContent).not.toContain("mcp-timeouts.json");
    expect(refused.view.container.textContent).not.toContain("<computer_home>");
  });

  it("adds a server through a form that reads the complete table first", async () => {
    const onGetMcpConfig = vi.fn(async () => ({ servers: [] }));
    const onSetMcpConfig = vi.fn(
      async (_computer: Computer, servers: ComputerMcpServerConfig[]) => ({ servers }),
    );
    const { view } = renderInfo(makeComputer({ kind: "local", name: "Studio", mcp_servers: [] }), {
      onGetMcpConfig,
      onSetMcpConfig,
    });
    openAdvanced(view.container);
    fireEvent.click(view.getByRole("button", { name: "Add server" }));
    await waitFor(() =>
      expect(view.container.querySelector("form.computer-mcp__form")).toBeTruthy(),
    );
    expect(onGetMcpConfig).toHaveBeenCalledWith(expect.objectContaining({ id: "c1" }));
    const name = view.container.querySelector<HTMLInputElement>('input[name="mcp_server_name"]');
    const command = view.container.querySelector<HTMLInputElement>(
      'input[name="mcp_server_command"]',
    );
    const args = view.container.querySelector<HTMLTextAreaElement>(
      'textarea[name="mcp_server_args"]',
    );
    if (!name || !command || !args) throw new Error("no MCP server form fields");
    await waitFor(() => expect(document.activeElement).toBe(name));
    enter(name, "notes");
    enter(command, "npx");
    enter(args, "notes-mcp\n--stdio");
    fireEvent.click(view.getByRole("button", { name: "Add variable" }));
    flush();
    const key = view.container.querySelector<HTMLInputElement>('input[name^="mcp_env_key_"]');
    const value = view.container.querySelector<HTMLInputElement>('input[name^="mcp_env_value_"]');
    if (!key || !value) throw new Error("no MCP environment fields");
    enter(key, "API_KEY");
    enter(value, "abc");
    fireEvent.click(view.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(onSetMcpConfig).toHaveBeenCalledWith(expect.objectContaining({ id: "c1" }), [
        {
          name: "notes",
          command: "npx",
          args: ["notes-mcp", "--stdio"],
          env: { API_KEY: "abc" },
        },
      ]),
    );
    await waitFor(() => expect(view.container.querySelector("form.computer-mcp__form")).toBeNull());
    expect(
      [...view.container.querySelectorAll(".computer-mcp__name")].map((row) => row.textContent),
    ).toEqual(["notes"]);
    expect(view.container.querySelector(".computer-mcp__status")?.textContent).toBe(
      "Saved. Changes apply right away.",
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Add server" })),
    );
  });

  it("edits a server while keeping unedited fields from the complete table", async () => {
    const onGetMcpConfig = vi.fn(async () => ({ servers: [alphaConfig, betaConfig] }));
    const onSetMcpConfig = vi.fn(
      async (_computer: Computer, servers: ComputerMcpServerConfig[]) => ({ servers }),
    );
    const { view } = renderInfo(
      makeComputer({
        kind: "local",
        name: "Studio",
        mcp_servers: [
          { name: "alpha", state: "running", tool_count: 2 },
          { name: "beta", state: "idle" },
        ],
      }),
      { onGetMcpConfig, onSetMcpConfig },
    );
    fireEvent.click(view.getByRole("button", { name: "Edit alpha" }));
    await waitFor(() =>
      expect(view.container.querySelector("form.computer-mcp__form")).toBeTruthy(),
    );
    const name = view.container.querySelector<HTMLInputElement>('input[name="mcp_server_name"]');
    const command = view.container.querySelector<HTMLInputElement>(
      'input[name="mcp_server_command"]',
    );
    const args = view.container.querySelector<HTMLTextAreaElement>(
      'textarea[name="mcp_server_args"]',
    );
    const envKey = view.container.querySelector<HTMLInputElement>('input[name^="mcp_env_key_"]');
    const envValue = view.container.querySelector<HTMLInputElement>(
      'input[name^="mcp_env_value_"]',
    );
    if (!name || !command || !args || !envKey || !envValue) {
      throw new Error("no MCP server form fields");
    }
    expect(name.value).toBe("alpha");
    expect(command.value).toBe("node");
    expect(args.value).toBe("server.js");
    expect(envKey.value).toBe("TOKEN");
    expect(envValue.value).toBe("secret");
    enter(name, "alpha-renamed");
    enter(command, "deno");
    enter(args, "server.js\n--port\n8080");
    enter(envValue, "secret-2");
    fireEvent.click(view.getByRole("button", { name: "Add variable" }));
    flush();
    const keys = view.container.querySelectorAll<HTMLInputElement>('input[name^="mcp_env_key_"]');
    const values = view.container.querySelectorAll<HTMLInputElement>(
      'input[name^="mcp_env_value_"]',
    );
    enter(keys[1] as HTMLInputElement, "MODE");
    enter(values[1] as HTMLInputElement, "dev");
    fireEvent.click(view.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(onSetMcpConfig).toHaveBeenCalledWith(expect.objectContaining({ id: "c1" }), [
        {
          name: "alpha-renamed",
          command: "deno",
          args: ["server.js", "--port", "8080"],
          env: { TOKEN: "secret-2", MODE: "dev" },
          cwd: "/srv/alpha",
          idle_timeout_secs: 900,
          startup_timeout_secs: 30,
          call_timeout_secs: 120,
        },
        betaConfig,
      ]),
    );
    await waitFor(() => expect(view.container.querySelector("form.computer-mcp__form")).toBeNull());
    expect(
      [...view.container.querySelectorAll(".computer-mcp__name")].map((row) => row.textContent),
    ).toEqual(["alpha-renamed", "beta"]);
    expect(view.container.querySelector(".computer-mcp__status")?.textContent).toBe(
      "Saved. Changes apply right away.",
    );
  });

  it("keeps untouched command and argument text exactly when only the name changes", async () => {
    const raw: ComputerMcpServerConfig = {
      ...alphaConfig,
      command: "  /opt/my tool/node  ",
      args: ["", " --stdio ", ""],
    };
    const onGetMcpConfig = vi.fn(async () => ({ servers: [raw] }));
    const onSetMcpConfig = vi.fn(
      async (_computer: Computer, servers: ComputerMcpServerConfig[]) => ({ servers }),
    );
    const { view } = renderInfo(
      makeComputer({
        kind: "local",
        name: "Studio",
        mcp_servers: [{ name: "alpha", state: "running", tool_count: 2 }],
      }),
      { onGetMcpConfig, onSetMcpConfig },
    );
    fireEvent.click(view.getByRole("button", { name: "Edit alpha" }));
    await waitFor(() =>
      expect(view.container.querySelector("form.computer-mcp__form")).toBeTruthy(),
    );
    const name = view.container.querySelector<HTMLInputElement>('input[name="mcp_server_name"]');
    const command = view.container.querySelector<HTMLInputElement>(
      'input[name="mcp_server_command"]',
    );
    const args = view.container.querySelector<HTMLTextAreaElement>(
      'textarea[name="mcp_server_args"]',
    );
    if (!name || !command || !args) throw new Error("no MCP server form fields");
    expect(command.value).toBe("  /opt/my tool/node  ");
    expect(args.value).toBe("\n --stdio \n");
    enter(name, "alpha-renamed");
    fireEvent.click(view.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(onSetMcpConfig).toHaveBeenCalledWith(expect.objectContaining({ id: "c1" }), [
        { ...raw, name: "alpha-renamed" },
      ]),
    );
  });

  it("removes a server only after an inline confirmation and keeps the other entries complete", async () => {
    const onGetMcpConfig = vi.fn(async () => ({ servers: [alphaConfig, betaConfig] }));
    const onSetMcpConfig = vi.fn(
      async (_computer: Computer, servers: ComputerMcpServerConfig[]) => ({ servers }),
    );
    const { view } = renderInfo(
      makeComputer({
        kind: "local",
        name: "Studio",
        mcp_servers: [
          { name: "alpha", state: "running", tool_count: 2 },
          { name: "beta", state: "idle" },
        ],
      }),
      { onGetMcpConfig, onSetMcpConfig },
    );
    const row = () =>
      view.container.querySelector<HTMLElement>('.computer-mcp__row[data-mcp-server="alpha"]');
    fireEvent.click(within(row() as HTMLElement).getByRole("button", { name: "Remove alpha" }));
    flush();
    fireEvent.click(within(row() as HTMLElement).getByRole("button", { name: "Cancel" }));
    flush();
    expect(onGetMcpConfig).not.toHaveBeenCalled();
    expect(onSetMcpConfig).not.toHaveBeenCalled();
    fireEvent.click(within(row() as HTMLElement).getByRole("button", { name: "Remove alpha" }));
    flush();
    fireEvent.click(within(row() as HTMLElement).getByRole("button", { name: "Remove alpha?" }));
    await waitFor(() =>
      expect(onSetMcpConfig).toHaveBeenCalledWith(expect.objectContaining({ id: "c1" }), [
        betaConfig,
      ]),
    );
    await waitFor(() =>
      expect(
        [...view.container.querySelectorAll(".computer-mcp__name")].map(
          (entry) => entry.textContent,
        ),
      ).toEqual(["beta"]),
    );
    expect(onGetMcpConfig).toHaveBeenCalledWith(expect.objectContaining({ id: "c1" }));
  });

  it("keeps the draft when the Space refuses a save, with the reason cleaned", async () => {
    const onGetMcpConfig = vi.fn(async () => ({ servers: [alphaConfig] }));
    const onSetMcpConfig = vi
      .fn()
      .mockRejectedValueOnce(
        new ApiError(
          400,
          "invalid_argument",
          'the Computer MCP server "alpha" has an unusable command',
        ),
      )
      .mockResolvedValueOnce({
        servers: [],
        error: "mcp.json configures more than 32 MCP servers",
      });
    const { view } = renderInfo(
      makeComputer({
        kind: "local",
        name: "Studio",
        mcp_servers: [{ name: "alpha", state: "idle" }],
      }),
      { onGetMcpConfig, onSetMcpConfig },
    );
    fireEvent.click(view.getByRole("button", { name: "Edit alpha" }));
    await waitFor(() =>
      expect(view.container.querySelector("form.computer-mcp__form")).toBeTruthy(),
    );
    const command = view.container.querySelector<HTMLInputElement>(
      'input[name="mcp_server_command"]',
    );
    if (!command) throw new Error("no command field");
    enter(command, "python -m x");
    fireEvent.click(view.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toContain("has an unusable command"),
    );
    expect(
      view.container.querySelector<HTMLInputElement>('input[name="mcp_server_command"]')?.value,
    ).toBe("python -m x");
    expect(view.container.querySelector("form.computer-mcp__form")).toBeTruthy();
    fireEvent.click(view.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toContain(
        "the MCP configuration configures more than 32 MCP servers",
      ),
    );
    expect(view.getByRole("alert").textContent).not.toContain("mcp.json");
    expect(view.container.querySelector("form.computer-mcp__form")).toBeTruthy();
  });

  it("lets the owner repair a refused configuration", async () => {
    const refusal =
      "mcp.json must be private to its owner (run `chmod 600 /home/ada/.neha/mcp.json`)";
    const onGetMcpConfig = vi.fn(async () => ({ servers: [], error: refusal }));
    const onSetMcpConfig = vi.fn(
      async (_computer: Computer, servers: ComputerMcpServerConfig[]) => ({ servers }),
    );
    const { view } = renderInfo(
      makeComputer({
        kind: "local",
        name: "Studio",
        mcp_servers: [],
        mcp_error: refusal,
      }),
      { onGetMcpConfig, onSetMcpConfig },
    );
    fireEvent.click(view.getByRole("button", { name: "Edit configuration" }));
    await waitFor(() =>
      expect(view.container.querySelector("form.computer-mcp__form")).toBeTruthy(),
    );
    const alert = view.getByRole("alert");
    expect(alert.textContent).toContain(
      "The Computer's MCP configuration was refused: the MCP configuration must be private to its owner",
    );
    expect(alert.textContent).not.toContain("mcp.json");
    const name = view.container.querySelector<HTMLInputElement>('input[name="mcp_server_name"]');
    const command = view.container.querySelector<HTMLInputElement>(
      'input[name="mcp_server_command"]',
    );
    if (!name || !command) throw new Error("no MCP server form fields");
    enter(name, "fixed");
    enter(command, "node");
    fireEvent.click(view.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(onSetMcpConfig).toHaveBeenCalledWith(expect.objectContaining({ id: "c1" }), [
        { name: "fixed", command: "node" },
      ]),
    );
    await waitFor(() => expect(view.container.querySelector("form.computer-mcp__form")).toBeNull());
    expect(view.queryByRole("alert")).toBeNull();
    expect(view.container.querySelector(".computer-mcp__row")?.textContent).toContain("fixed");
  });

  it("shows the backend's upgrade or offline guidance when a read is refused", async () => {
    const onGetMcpConfig = vi
      .fn()
      .mockRejectedValueOnce(
        new ApiError(
          400,
          "invalid_argument",
          "this Computer speaks channel version 26, which cannot read or change its Computer MCP servers; update the Computer to channel version 27 and reconnect it, then try again",
        ),
      )
      .mockRejectedValueOnce(
        new ApiError(
          400,
          "invalid_argument",
          "This computer is offline. Connect it before reading or changing its MCP servers.",
        ),
      );
    const { view } = renderInfo(makeComputer({ kind: "local", name: "Studio", mcp_servers: [] }), {
      onGetMcpConfig,
    });
    openAdvanced(view.container);
    fireEvent.click(view.getByRole("button", { name: "Add server" }));
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toContain(
        "update the Computer to channel version 27",
      ),
    );
    expect(view.container.querySelector("form.computer-mcp__form")).toBeNull();
    fireEvent.click(view.getByRole("button", { name: "Add server" }));
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toContain("This computer is offline."),
    );
    expect(view.container.querySelector("form.computer-mcp__form")).toBeNull();
  });

  it("keeps the list without edit controls for a non-owner or a process-local Hosted Computer", () => {
    const servers: McpServerInfo[] = [{ name: "alpha", state: "running", tool_count: 1 }];
    const nonOwner = renderInfo(
      makeComputer({ kind: "local", name: "Studio", mcp_servers: servers }),
      { accountId: "u2" },
    );
    expect(nonOwner.view.container.querySelectorAll(".computer-mcp__row")).toHaveLength(1);
    expect(nonOwner.view.container.querySelector(".computer-mcp button")).toBeNull();
    cleanup();

    const processLocal = renderInfo(
      makeComputer({ kind: "hosted", name: "Space", mcp_servers: servers }),
      { accountId: "u1", computeSupported: false },
    );
    expect(processLocal.view.container.querySelectorAll(".computer-mcp__row")).toHaveLength(1);
    expect(processLocal.view.container.querySelector(".computer-mcp button")).toBeNull();
    cleanup();

    const workerHosted = renderInfo(
      makeComputer({ kind: "hosted", name: "Space", mcp_servers: servers }),
      { accountId: "u1", computeSupported: true },
    );
    expect(
      within(workerHosted.view.container).getByRole("button", { name: "Edit alpha" }),
    ).toBeTruthy();
  });

  it("hides the empty Advanced fold for a non-owner or an unconfigured process-local Hosted Computer", () => {
    const nonOwner = renderInfo(makeComputer({ kind: "local", name: "Studio", mcp_servers: [] }), {
      accountId: "u2",
    });
    expect(nonOwner.view.container.querySelector(".computer-advanced")).toBeNull();
    cleanup();

    const processLocal = renderInfo(
      makeComputer({ kind: "hosted", name: "Space", working_dir: "", mcp_servers: [] }),
      { accountId: "u1", computeSupported: false },
    );
    expect(processLocal.view.container.querySelector(".computer-advanced")).toBeNull();
  });
});

describe("SSH upgrade section", () => {
  const ssh: NonNullable<Computer["ssh"]> = {
    host: "build.example.com",
    port: 2222,
    username: "deploy",
    host_key_fingerprint: "SHA256:recorded",
    auth_kind: "private_key",
    read_only: false,
  };
  function sshComputer(overrides: Partial<Computer> = {}): Computer {
    return makeComputer({
      kind: "ssh",
      name: "Build",
      working_dir: "/srv/app",
      ssh,
      ssh_status: "ready",
      ...overrides,
    });
  }
  function renderUpgrade(
    computer: Computer = sshComputer(),
    options: {
      onStart?: (computer: string, releaseBase?: string) => Promise<string | null>;
      onStatus?: (computer: string, job: string) => Promise<SshUpgradeJob | null>;
      onUpgraded?: (computer: string) => void;
      onNote?: (note: MessageKey | null) => void;
    } = {},
  ) {
    const [current, setCurrent] = createSignal(computer);
    const onStart = options.onStart ?? vi.fn(async () => "job-1");
    const onStatus = options.onStatus ?? vi.fn(async () => null);
    const onUpgraded = options.onUpgraded ?? vi.fn();
    const onNote = options.onNote ?? vi.fn();
    const view = render(() => (
      <SshUpgradeSection
        computer={current}
        onStart={onStart}
        onStatus={onStatus}
        onUpgraded={onUpgraded}
        onNote={onNote}
      />
    ));
    return { view, setCurrent, onStart, onStatus, onUpgraded, onNote };
  }

  it("shows the reported steps and opens the new Local Computer when the job succeeds", async () => {
    vi.useFakeTimers();
    try {
      const installing: SshUpgradeJob = {
        state: "running",
        step: "install",
        completed: ["probe", "download"],
      };
      const done: SshUpgradeJob = {
        state: "succeeded",
        step: "done",
        completed: ["probe", "download", "install", "pair", "wait"],
        computer: "local-1",
      };
      const onStatus = vi.fn().mockResolvedValueOnce(installing).mockResolvedValueOnce(done);
      const { view, onStart, onUpgraded, onNote } = renderUpgrade(sshComputer(), { onStatus });
      expect(view.container.querySelector(".computer-ssh-upgrade__confirm")).toBeNull();

      fireEvent.click(view.getByRole("button", { name: "Upgrade to Local Computer" }));
      flush();
      expect(onStart).not.toHaveBeenCalled();
      expect(view.container.querySelector(".computer-ssh-upgrade__confirm")).toBeTruthy();
      const cancel = view.getByRole("button", { name: "Cancel" });
      const start = view.getByRole("button", { name: "Start upgrade" });
      expect(cancel.compareDocumentPosition(start) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
      fireEvent.click(start);
      flush();
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(onStart).toHaveBeenCalledWith("c1");
      expect(onStatus).toHaveBeenCalledWith("c1", "job-1");

      const step = (name: string) =>
        view.container.querySelector<HTMLElement>(
          `.computer-ssh-upgrade__step[data-step="${name}"]`,
        );
      expect(step("probe")?.className).toContain("is-done");
      expect(step("download")?.className).toContain("is-done");
      expect(step("install")?.className).toContain("is-current");
      expect(step("install")?.getAttribute("aria-current")).toBe("step");
      expect(step("pair")?.className).toContain("is-pending");
      expect(step("wait")?.className).toContain("is-pending");
      expect(view.container.querySelector(".spinner")).toBeTruthy();
      expect(view.queryByRole("button", { name: "Upgrade to Local Computer" })).toBeNull();

      await vi.advanceTimersByTimeAsync(900);
      flush();
      expect(onUpgraded).toHaveBeenCalledWith("local-1");
      expect(onNote).toHaveBeenCalledWith("settings.computers.ssh.upgrade.done");
      for (const name of ["probe", "download", "install", "pair", "wait"]) {
        expect(step(name)?.className).toContain("is-done");
      }
      expect(view.container.querySelector(".spinner")).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("explains why a read-only SSH Computer cannot be upgraded", () => {
    const { view } = renderUpgrade(sshComputer({ ssh: { ...ssh, read_only: true } }));
    expect(view.queryByRole("button", { name: "Upgrade to Local Computer" })).toBeNull();
    expect(view.container.textContent).toContain(
      "This SSH Computer is read-only, so it cannot be upgraded. Edit the connection and turn off Read-only first.",
    );
  });

  it("shows a failed job's error and manual command, then allows a retry", async () => {
    vi.useFakeTimers();
    try {
      const failed: SshUpgradeJob = {
        state: "failed",
        step: "pair",
        completed: ["probe", "download", "install"],
        error: "The machine could not pair.",
        manual_command: "neha computer pair --space http://127.0.0.1:9",
      };
      const onStatus = vi.fn(async () => failed);
      const { view, onStart, onNote } = renderUpgrade(sshComputer(), { onStatus });
      fireEvent.click(view.getByRole("button", { name: "Upgrade to Local Computer" }));
      flush();
      fireEvent.click(view.getByRole("button", { name: "Start upgrade" }));
      flush();
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(onStart).toHaveBeenCalledWith("c1");
      expect(view.getByRole("alert").textContent).toBe("The machine could not pair.");
      expect(view.container.querySelector(".command-snippet__code")?.textContent).toBe(
        "neha computer pair --space http://127.0.0.1:9",
      );
      expect(
        view.container.querySelector(".computer-ssh-upgrade__step[data-step='pair']")?.className,
      ).toContain("is-failed");
      expect(onNote).not.toHaveBeenCalledWith("settings.computers.ssh.upgrade.done");

      // Retrying clears the failure and asks for confirmation again before a
      // second request goes out.
      fireEvent.click(view.getByRole("button", { name: "Try again" }));
      flush();
      expect(view.container.querySelector(".computer-ssh-upgrade__confirm")).toBeTruthy();
      expect(view.queryByRole("alert")).toBeNull();
      expect(onStart).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("offers to check again when the job status cannot be read", async () => {
    vi.useFakeTimers();
    try {
      const running: SshUpgradeJob = { state: "running", step: "probe", completed: [] };
      const done: SshUpgradeJob = {
        state: "succeeded",
        step: "done",
        completed: ["probe", "download", "install", "pair", "wait"],
        computer: "local-1",
      };
      const onStatus = vi
        .fn()
        .mockResolvedValueOnce(running)
        .mockResolvedValueOnce(null)
        .mockResolvedValueOnce(done);
      const { view, onUpgraded } = renderUpgrade(sshComputer(), { onStatus });
      fireEvent.click(view.getByRole("button", { name: "Upgrade to Local Computer" }));
      flush();
      fireEvent.click(view.getByRole("button", { name: "Start upgrade" }));
      flush();
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(
        view.container.querySelector(".computer-ssh-upgrade__step[data-step='probe']")?.className,
      ).toContain("is-current");

      await vi.advanceTimersByTimeAsync(900);
      flush();
      expect(view.getByRole("alert").textContent).toBe(
        "The upgrade status could not be read. Check the Computers list to see whether it finished.",
      );
      expect(view.queryByRole("button", { name: "Upgrade to Local Computer" })).toBeNull();
      fireEvent.click(view.getByRole("button", { name: "Try again" }));
      flush();
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(onStatus).toHaveBeenCalledTimes(3);
      expect(onUpgraded).toHaveBeenCalledWith("local-1");
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("Computer MCP paste, test, and draft handoff", () => {
  it("distinguishes Local vs worker-backed Hosted execution boundaries and masks env values", async () => {
    const localView = renderInfo(
      makeComputer({
        kind: "local",
        name: "Desk Mac",
        mcp_servers: [{ name: "alpha", state: "idle" }],
      }),
      { onGetMcpConfig: async () => ({ servers: [alphaConfig] }) },
    );
    expect(localView.view.container.querySelector(".computer-mcp__hint")?.textContent).toContain(
      "natively on this machine",
    );
    fireEvent.click(localView.view.getByRole("button", { name: "Edit alpha" }));
    await waitFor(() =>
      expect(
        localView.view.container.querySelector<HTMLInputElement>('input[name^="mcp_env_value_"]'),
      ).toBeTruthy(),
    );
    const envInput = localView.view.container.querySelector<HTMLInputElement>(
      'input[name^="mcp_env_value_"]',
    );
    expect(envInput?.type).toBe("password");
    cleanup();

    const hostedView = renderInfo(
      makeComputer({
        kind: "hosted",
        name: "Cloud Worker",
        mcp_servers: [{ name: "alpha", state: "idle" }],
      }),
      { computeSupported: true },
    );
    expect(hostedView.view.container.querySelector(".computer-mcp__hint")?.textContent).toContain(
      "isolated Hosted Computer",
    );
  });

  it("tests a saved server inline and displays discovered tools or redacted errors", async () => {
    const onTestMcp = vi
      .fn()
      .mockResolvedValueOnce({
        server: "alpha",
        connected: true,
        tool_count: 2,
        tools: [
          { name: "navigate", description: "Open URL" },
          { name: "click", description: "Click element" },
        ],
      })
      .mockResolvedValueOnce({
        server: "alpha",
        connected: false,
        tool_count: 0,
        tools: [],
        error: "failed reading /home/ada/.config/neha/mcp.json: spawn ENOENT",
      });
    const { view } = renderInfo(
      makeComputer({
        kind: "local",
        name: "Desk Mac",
        mcp_servers: [{ name: "alpha", state: "idle" }],
      }),
      { onTestMcp },
    );

    fireEvent.click(view.getByRole("button", { name: "Test alpha" }));
    await waitFor(() =>
      expect(view.container.querySelector('[data-mcp-test-result="alpha"]')?.textContent).toContain(
        "Connected · 2 tools",
      ),
    );
    expect(view.container.querySelector('[data-mcp-test-result="alpha"]')?.textContent).toContain(
      "navigate, click",
    );

    fireEvent.click(view.getByRole("button", { name: "Test alpha" }));
    await waitFor(() =>
      expect(view.container.querySelector('[data-mcp-test-result="alpha"]')?.textContent).toContain(
        "spawn ENOENT",
      ),
    );
    expect(
      view.container.querySelector('[data-mcp-test-result="alpha"]')?.textContent,
    ).not.toContain("/home/ada");
  });

  it("parses single-server JSON into the add form without auto-saving and guides remote URLs to Plugins", async () => {
    const onGetMcpConfig = vi.fn(async () => ({ servers: [alphaConfig] }));
    const onSetMcpConfig = vi.fn(
      async (_computer: Computer, servers: ComputerMcpServerConfig[]) => ({ servers }),
    );
    const { view } = renderInfo(
      makeComputer({
        kind: "local",
        name: "Desk Mac",
        mcp_servers: [{ name: "alpha", state: "idle" }],
      }),
      { onGetMcpConfig, onSetMcpConfig },
    );

    fireEvent.click(view.getByRole("button", { name: "Paste JSON" }));
    await waitFor(() =>
      expect(view.container.querySelector('textarea[name="mcp_paste_snippet"]')).toBeTruthy(),
    );
    const textarea = view.container.querySelector<HTMLTextAreaElement>(
      'textarea[name="mcp_paste_snippet"]',
    );

    // Pasting a remote URL explains it belongs in Plugins instead.
    enter(textarea, "https://mcp.linear.app/mcp");
    fireEvent.click(view.getByRole("button", { name: "Parse & fill" }));
    flush();
    expect(view.container.textContent).toContain("https://mcp.linear.app/mcp");
    expect(view.container.textContent).toContain("Plugins");
    expect(onSetMcpConfig).not.toHaveBeenCalled();

    // Pasting a single server fills the review form without auto-saving.
    enter(
      textarea,
      JSON.stringify({
        mcpServers: {
          playwright: {
            command: "npx",
            args: ["-y", "@playwright/mcp@latest"],
            env: { PW_TOKEN: "secret-val" },
          },
        },
      }),
    );
    fireEvent.click(view.getByRole("button", { name: "Parse & fill" }));
    flush();
    expect(onSetMcpConfig).not.toHaveBeenCalled();
    expect(
      view.container.querySelector<HTMLInputElement>('input[name="mcp_server_name"]')?.value,
    ).toBe("playwright");
    expect(
      view.container.querySelector<HTMLInputElement>('input[name="mcp_server_command"]')?.value,
    ).toBe("npx");
    expect(
      view.container.querySelector<HTMLInputElement>('input[name^="mcp_env_value_"]')?.type,
    ).toBe("password");
  });

  it("shows a conflict-aware checklist when importing multiple servers from mcpServers JSON", async () => {
    const onGetMcpConfig = vi.fn(async () => ({ servers: [alphaConfig] }));
    const onSetMcpConfig = vi.fn(
      async (_computer: Computer, servers: ComputerMcpServerConfig[]) => ({ servers }),
    );
    const { view } = renderInfo(
      makeComputer({
        kind: "local",
        name: "Desk Mac",
        mcp_servers: [{ name: "alpha", state: "idle" }],
      }),
      { onGetMcpConfig, onSetMcpConfig },
    );

    fireEvent.click(view.getByRole("button", { name: "Paste JSON" }));
    await waitFor(() =>
      expect(view.container.querySelector('textarea[name="mcp_paste_snippet"]')).toBeTruthy(),
    );
    const textarea = view.container.querySelector<HTMLTextAreaElement>(
      'textarea[name="mcp_paste_snippet"]',
    );
    enter(
      textarea,
      JSON.stringify({
        mcpServers: {
          alpha: { command: "npx", args: ["new-alpha"] },
          playwright: { command: "npx", args: ["-y", "@playwright/mcp@latest"] },
        },
      }),
    );
    fireEvent.click(view.getByRole("button", { name: "Parse & fill" }));
    flush();

    const checkboxes = [
      ...view.container.querySelectorAll<HTMLInputElement>(
        '[data-mcp-paste-import] input[type="checkbox"]',
      ),
    ];
    expect(checkboxes).toHaveLength(2);
    // Conflicting existing server `alpha` stays unchecked by default; new `playwright` is checked.
    expect(checkboxes[0]?.checked).toBe(false);
    expect(checkboxes[1]?.checked).toBe(true);
    expect(view.container.textContent).toContain("Overwrites existing");

    fireEvent.click(view.getByRole("button", { name: "Import selected (1)" }));
    await waitFor(() => expect(onSetMcpConfig).toHaveBeenCalledTimes(1));
    // Existing `alpha` is preserved untouched with its cwd/timeouts; `playwright` is appended.
    expect(onSetMcpConfig).toHaveBeenCalledWith(expect.objectContaining({ id: "c1" }), [
      alphaConfig,
      { name: "playwright", command: "npx", args: ["-y", "@playwright/mcp@latest"] },
    ]);
  });

  it("auto-expands Advanced and prefills the add form on a draft handoff from Plugins", async () => {
    const onGetMcpConfig = vi.fn(async () => ({ servers: [] }));
    const onSetMcpConfig = vi.fn(
      async (_computer: Computer, servers: ComputerMcpServerConfig[]) => ({ servers }),
    );
    requestComputerMcpDraft("c1", "npx -y @playwright/mcp@latest --headless");
    const { view } = renderInfo(
      makeComputer({ kind: "local", name: "Desk Mac", mcp_servers: [] }),
      { onGetMcpConfig, onSetMcpConfig },
    );

    await waitFor(() =>
      expect(
        view.container.querySelector<HTMLInputElement>('input[name="mcp_server_name"]')?.value,
      ).toBe("playwright-mcp"),
    );
    expect(
      view.container.querySelector<HTMLInputElement>('input[name="mcp_server_command"]')?.value,
    ).toBe("npx");
    expect(onSetMcpConfig).not.toHaveBeenCalled();
  });

  it("shows an offline notice without calling getConfig when a draft targets an offline Computer", async () => {
    const onGetMcpConfig = vi.fn(async () => ({ servers: [] }));
    requestComputerMcpDraft("c1", "npx -y @playwright/mcp@latest");
    const { view } = renderInfo(
      makeComputer({ kind: "local", name: "Desk Mac", online: false, mcp_servers: [] }),
      { onGetMcpConfig },
    );

    await waitFor(() =>
      expect(view.container.querySelector(".computer-mcp__error")?.textContent).toContain(
        "This Computer is offline",
      ),
    );
    expect(onGetMcpConfig).not.toHaveBeenCalled();
  });
});
