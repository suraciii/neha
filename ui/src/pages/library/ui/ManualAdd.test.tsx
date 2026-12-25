import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import { button, element } from "@/test/view";
import ManualAdd, { type ManualAddProps } from "./ManualAdd";

function renderManual(overrides: Partial<ManualAddProps> = {}) {
  const props: ManualAddProps = {
    accountId: "u1",
    isAdmin: true,
    members: 1,
    allowCustomMcpUrls: true,
    bots: [],
    busy: false,
    onAddIntegration: vi.fn(async () => true),
    onSignIn: vi.fn(async () => {}),
    onAddSkill: vi.fn(async () => true),
    onPreviewSource: vi.fn(async () => true),
    onPreviewUrl: vi.fn(async () => true),
    kind: "mcp",
    onKind: vi.fn(),
    source: "",
    onSource: vi.fn(),
    ...overrides,
  };
  const view = render(() => <ManualAdd {...props} />);
  flush();
  return view;
}

function nameInput(view: ReturnType<typeof renderManual>, form: string): HTMLInputElement {
  return element<HTMLInputElement>(view, `form[data-form="${form}"] input[name="server_name"]`);
}

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

describe("ManualAdd name limits", () => {
  it("caps a Space package name at 28 and a personal MCP name at 32", () => {
    const view = renderManual();
    // An Admin's Space package synthesizes `<name>-mcp` for its server.
    expect(nameInput(view, "mcp-url-preview").maxLength).toBe(28);

    flush(() => fireEvent.click(button(view, "Only me")));
    // The personal MCP name is the server key itself.
    expect(nameInput(view, "mcp-add").maxLength).toBe(32);
  });

  it("keeps the Skill name limit unchanged", () => {
    const view = renderManual({ kind: "skill" });
    expect(element<HTMLInputElement>(view, 'input[name="skill_name"]').maxLength).toBe(64);
  });
});

describe("ManualAdd credential scope", () => {
  it("hides the scope choice and keeps URL preview in a personal Local Deployment", async () => {
    const onPreviewUrl = vi.fn(async () => true);
    const view = renderManual({ soloLocal: true, onPreviewUrl });
    expect(view.container.textContent).not.toContain("Only me");
    expect(view.container.textContent).not.toContain("Everyone in this Space");

    const form = element<HTMLFormElement>(view, 'form[data-form="mcp-url-preview"]');
    flush(() =>
      fireEvent.input(
        element<HTMLInputElement>(
          view,
          'form[data-form="mcp-url-preview"] input[name="server_url"]',
        ),
        { target: { value: "https://mcp.example.com/search" } },
      ),
    );
    flush(() => fireEvent.submit(form));
    await waitFor(() =>
      expect(onPreviewUrl).toHaveBeenCalledWith({
        url: "https://mcp.example.com/search",
      }),
    );
  });

  it("previews a personal MCP URL for a Member and tailors actions to auth_required", async () => {
    const onPreviewPersonalUrl = vi.fn(async () => true);
    const onAddIntegration = vi.fn(async () => true);
    const onSignIn = vi.fn(async () => {});
    const view = renderManual({
      isAdmin: false,
      onPreviewPersonalUrl,
      onAddIntegration,
      onSignIn,
    });
    const previewForm = element<HTMLFormElement>(view, 'form[data-form="mcp-personal-preview"]');
    flush(() =>
      fireEvent.input(
        element<HTMLInputElement>(
          view,
          'form[data-form="mcp-personal-preview"] input[name="server_url"]',
        ),
        { target: { value: "https://public.example.com/mcp" } },
      ),
    );
    flush(() => fireEvent.submit(previewForm));
    await waitFor(() =>
      expect(onPreviewPersonalUrl).toHaveBeenCalledWith({
        url: "https://public.example.com/mcp",
      }),
    );

    cleanup();
    // Public server preview adds directly without demanding a token first.
    const publicView = renderManual({
      isAdmin: false,
      onPreviewPersonalUrl,
      onAddIntegration,
      personalPreview: {
        url: "https://public.example.com/mcp",
        name: "public-docs",
        title: "Public Docs",
        description: "Read public documentation.",
        version: "1.0.0",
        homepage: null,
        auth_required: false,
        tools: [{ name: "search", description: "Search docs" }],
        tool_count: 1,
        resource_name: null,
        resource_documentation: null,
      },
    });
    expect(publicView.container.textContent).toContain("No sign-in needed");
    expect(publicView.container.textContent).toContain("1 public tool available");
    flush(() => fireEvent.submit(element(publicView, 'form[data-form="mcp-add"]')));
    await waitFor(() =>
      expect(onAddIntegration).toHaveBeenCalledWith({
        name: "public-docs",
        url: "https://public.example.com/mcp",
        scope: "user",
        token: "",
      }),
    );

    cleanup();
    // Protected server preview leads with Sign in with server when token is empty.
    const authView = renderManual({
      isAdmin: false,
      onPreviewPersonalUrl,
      onAddIntegration,
      onSignIn,
      personalPreview: {
        url: "https://private.example.com/mcp",
        name: "private-api",
        title: "Private API",
        description: null,
        version: null,
        homepage: null,
        auth_required: true,
        tools: [],
        tool_count: 0,
        resource_name: "Private MCP",
        resource_documentation: null,
      },
    });
    expect(authView.container.textContent).toContain("Sign-in required");
    expect(authView.container.textContent).toContain("Sign-in service: Private MCP");
    // Pressing Enter (submitting the form) with an empty/whitespace token routes to OAuth sign-in
    // rather than attempting an anonymous mcp_add against an auth-required server.
    flush(() => fireEvent.submit(element(authView, 'form[data-form="mcp-add"]')));
    await waitFor(() =>
      expect(onSignIn).toHaveBeenCalledWith({
        name: "private-api",
        url: "https://private.example.com/mcp",
        scope: "user",
      }),
    );
    expect(onAddIntegration).toHaveBeenCalledTimes(1);
  });

  it("keeps the Admin scope choice with a Space default outside a personal Local Deployment", () => {
    const view = renderManual({ isAdmin: true, members: 1 });
    expect(button(view, "Only me")).toBeTruthy();
    // An Admin outside solo Local still starts with a Space package preview.
    expect(view.container.querySelector('form[data-form="mcp-url-preview"]')).toBeTruthy();
    flush(() => fireEvent.click(button(view, "Only me")));
    expect(view.container.querySelector('form[data-form="mcp-add"]')).toBeTruthy();
  });

  it("shows a read-only preview with an Admin-required notice when custom URLs are disabled", () => {
    const onClearPersonalPreview = vi.fn();
    const view = renderManual({
      isAdmin: false,
      allowCustomMcpUrls: false,
      onPreviewPersonalUrl: vi.fn(async () => true),
      personalPreview: {
        name: "drawio",
        url: "https://mcp.drawio.example/mcp",
        title: "Draw.io",
        description: "Diagram tools",
        version: null,
        homepage: null,
        auth_required: false,
        resource_name: null,
        resource_documentation: null,
        tools: [{ name: "render_diagram", description: "Render a diagram" }],
        tool_count: 1,
      },
      onClearPersonalPreview,
    });
    expect(view.container.querySelector("[data-personal-mcp-preview]")).toBeTruthy();
    expect(view.container.querySelector("[data-personal-mcp-admin-only]")?.textContent).toContain(
      "Ask a Space Admin to install this plugin for the Space.",
    );
    expect(view.container.querySelector('input[name="server_name"]')).toBeNull();
    flush(() => fireEvent.click(button(view, "Back")));
    expect(onClearPersonalPreview).toHaveBeenCalledTimes(1);
  });

  it("detects pasted local commands and routes directly to a single eligible Personal Computer", () => {
    const makeComputer = (overrides: Record<string, unknown> = {}) => ({
      id: "c-local",
      owner: "u1",
      kind: "local",
      online: true,
      working_dir: "/home/ada/Neha",
      name: "Desk Mac",
      sharing: "shared" as const,
      space: false,
      screen: false,
      app_control: false,
      permissions: [],
      asleep: false,
      starting: false,
      supports_grants: true,
      supports_full_access: false,
      supports_cwd: true,
      path_style: "posix" as const,
      sandboxed: false,
      ...overrides,
    });
    const onOpenComputerMcp = vi.fn();
    const view = renderManual({
      isAdmin: true,
      soloLocal: true,
      computers: [makeComputer()],
      onOpenComputerMcp,
    });
    const urlInput = view.container.querySelector<HTMLInputElement>('input[name="server_url"]');
    if (!urlInput) throw new Error("expected server_url input");
    // Incremental typing: detection triggers on the first input and must hand
    // off the latest full snippet after subsequent edits.
    flush(() => fireEvent.input(urlInput, { target: { value: "npx -y" } }));
    expect(view.container.querySelector("[data-local-mcp-guide]")).toBeTruthy();
    const snippet = "npx -y @playwright/mcp@latest --headless";
    flush(() => fireEvent.input(urlInput, { target: { value: snippet } }));

    flush(() => fireEvent.click(button(view, "Continue on Desk Mac")));
    expect(onOpenComputerMcp).toHaveBeenCalledWith("c-local", snippet);

    // Multi-line JSONC paste must call preventDefault() so the browser does not
    // strip newlines and wipe the preserved snippet via a synthetic input event.
    onOpenComputerMcp.mockClear();
    const multilineJsonc = `// local mcp\n{\n  "mcpServers": {\n    "files": { "command": "npx", "args": ["-y", "fs-mcp"] }\n  }\n}`;
    const pasteEvent = new Event("paste", { bubbles: true, cancelable: true }) as ClipboardEvent;
    Object.defineProperty(pasteEvent, "clipboardData", {
      value: { getData: () => multilineJsonc },
    });
    flush(() => urlInput.dispatchEvent(pasteEvent));
    expect(pasteEvent.defaultPrevented).toBe(true);
    flush(() => fireEvent.click(button(view, "Continue on Desk Mac")));
    expect(onOpenComputerMcp).toHaveBeenCalledWith("c-local", multilineJsonc);
  });

  it("lets the user pick among multiple eligible Computers while excluding SSH and process-local Hosted", () => {
    const makeComputer = (overrides: Record<string, unknown> = {}) => ({
      id: "c-local",
      owner: "u1",
      kind: "local",
      online: true,
      working_dir: "/home/ada/Neha",
      name: "My Laptop",
      sharing: "shared" as const,
      space: false,
      screen: false,
      app_control: false,
      permissions: [],
      asleep: false,
      starting: false,
      supports_grants: true,
      supports_full_access: false,
      supports_cwd: true,
      path_style: "posix" as const,
      sandboxed: false,
      ...overrides,
    });
    const onOpenComputerMcp = vi.fn();
    const view = renderManual({
      isAdmin: false,
      computers: [
        makeComputer({ id: "c-ssh", kind: "ssh", working_dir: "/srv", name: "SSH Box" }),
        makeComputer({
          id: "c-hosted",
          kind: "hosted",
          working_dir: "/workspace",
          name: "Cloud Worker",
          screen: true,
          sandboxed: true,
        }),
        makeComputer({ id: "c-local", kind: "local", name: "My Laptop" }),
      ],
      computeSupported: true,
      onOpenComputerMcp,
    });
    const urlInput = view.container.querySelector<HTMLInputElement>('input[name="server_url"]');
    if (!urlInput) throw new Error("expected server_url input");
    const jsonSnippet = '{"mcpServers":{"files":{"command":"npx","args":["-y","fs-mcp"]}}}';
    flush(() => fireEvent.input(urlInput, { target: { value: jsonSnippet } }));

    const select = view.container.querySelector<HTMLSelectElement>(
      'select[name="local_mcp_computer"]',
    );
    if (!select) throw new Error("expected computer selector");
    const optionTexts = [...select.options].map((opt) => opt.textContent ?? "");
    expect(optionTexts).toHaveLength(2);
    expect(optionTexts[0]).toContain("My Laptop");
    expect(optionTexts[1]).toContain("Cloud Worker");
    expect(optionTexts.join(" ")).not.toContain("SSH Box");

    flush(() => fireEvent.change(select, { target: { value: "c-hosted" } }));
    flush(() => fireEvent.click(button(view, "Continue on selected computer")));
    expect(onOpenComputerMcp).toHaveBeenCalledWith("c-hosted", jsonSnippet);
  });

  it("guides the user to pair a Local Computer when no eligible Computer exists (excluding revoked Local and non-daemon Hosted)", () => {
    const onOpenComputerPairing = vi.fn();
    const onPreviewPersonalUrl = vi.fn(async () => true);
    const view = renderManual({
      isAdmin: false,
      computers: [
        {
          id: "c-revoked",
          owner: "u1",
          kind: "local",
          paired: false,
          online: false,
          working_dir: "/home/ada/Neha",
          name: "Old Mac",
          sharing: "shared",
          space: false,
          screen: false,
          app_control: false,
          permissions: [],
          asleep: false,
          starting: false,
          supports_grants: true,
          supports_full_access: false,
          supports_cwd: true,
          path_style: "posix",
          sandboxed: false,
        },
        {
          id: "c-process-hosted",
          owner: "u1",
          kind: "hosted",
          online: true,
          working_dir: "/workspace",
          name: "Process Hosted",
          sharing: "shared",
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
          sandboxed: false,
        },
      ],
      computeSupported: false,
      onPreviewPersonalUrl,
      onOpenComputerPairing,
    });
    const urlInput = view.container.querySelector<HTMLInputElement>('input[name="server_url"]');
    if (!urlInput) throw new Error("expected server_url input");
    flush(() => fireEvent.input(urlInput, { target: { value: "npx -y @playwright/mcp@latest" } }));
    expect(view.container.querySelector("[data-local-mcp-guide]")).toBeTruthy();
    // Remote Preview & Add is disabled while a local command is detected.
    expect(button(view, "Preview & Add").disabled).toBe(true);
    flush(() => fireEvent.submit(urlInput.closest("form") as HTMLFormElement));
    expect(onPreviewPersonalUrl).not.toHaveBeenCalled();

    flush(() => fireEvent.click(button(view, "Pair a Local Computer")));
    expect(onOpenComputerPairing).toHaveBeenCalledTimes(1);
  });
});
