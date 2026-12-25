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
});
