import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { Computer } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import ComputerInfoSection from "./ComputerInfoSection";
import ComputerPermissionSection from "./ComputerPermissionSection";
import ComputerRuntimeSection from "./ComputerRuntimeSection";
import ComputerWorkspaceSection from "./ComputerWorkspaceSection";
import type {
  PermissionDetailState,
  PolicyDraft,
  RuntimeDetailState,
  ScreenGeometryDraft,
  WorkspaceDetailState,
  WorkspaceDraft,
} from "./types";

afterEach(cleanup);
beforeEach(() => setLocale("en-US"));

function makeComputer(overrides: Partial<Computer> = {}): Computer {
  return {
    id: "c1",
    owner: "u1",
    kind: "local",
    online: true,
    workspace: "/workspace/first",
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
  const [screenGeometryDraft, setScreenGeometryDraft] = createSignal<ScreenGeometryDraft | null>(
    null,
  );
  return { policyDraft, setPolicyDraft, screenGeometryDraft, setScreenGeometryDraft };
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

  it("keeps the workspace editor mounted and focused when the Computer changes", () => {
    const [computer, setComputer] = createSignal(makeComputer({ workspace: "/workspace/first" }));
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

    setComputer(makeComputer({ workspace: "/workspace/second", online: false }));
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
        workspace: "/srv/one",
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
        workspace: "/srv/two",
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
    expect(view.container.textContent).toContain("mcp.json was refused: bad config");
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
