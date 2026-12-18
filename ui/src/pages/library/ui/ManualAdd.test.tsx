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
  it("caps a Space package name at 28 and a personal raw MCP name at 32", () => {
    const view = renderManual();
    // An Admin's Space package synthesizes `<name>-mcp` for its server.
    expect(nameInput(view, "mcp-url-preview").maxLength).toBe(28);

    flush(() => fireEvent.click(button(view, "Only me")));
    // The personal raw MCP name is the server key itself.
    expect(nameInput(view, "mcp-add").maxLength).toBe(32);
  });

  it("keeps the Skill name limit unchanged", () => {
    const view = renderManual({ kind: "skill" });
    expect(element<HTMLInputElement>(view, 'input[name="skill_name"]').maxLength).toBe(64);
  });
});

describe("ManualAdd credential scope", () => {
  it("hides the scope choice and adds a personal server in a personal Local Deployment", async () => {
    const onAddIntegration = vi.fn(async () => true);
    const view = renderManual({ soloLocal: true, onAddIntegration });
    expect(view.container.textContent).not.toContain("Only me");
    expect(view.container.textContent).not.toContain("Everyone in this Space");

    const form = element<HTMLFormElement>(view, 'form[data-form="mcp-add"]');
    flush(() => fireEvent.input(nameInput(view, "mcp-add"), { target: { value: "Search" } }));
    flush(() =>
      fireEvent.input(
        element<HTMLInputElement>(view, 'form[data-form="mcp-add"] input[name="server_url"]'),
        { target: { value: "https://mcp.example.com/search" } },
      ),
    );
    flush(() =>
      fireEvent.input(
        element<HTMLInputElement>(view, 'form[data-form="mcp-add"] input[name="server_token"]'),
        { target: { value: "secret" } },
      ),
    );
    flush(() => fireEvent.submit(form));
    await waitFor(() =>
      expect(onAddIntegration).toHaveBeenCalledWith({
        name: "Search",
        url: "https://mcp.example.com/search",
        scope: "user",
        token: "secret",
      }),
    );
  });

  it("keeps the Admin scope choice with a Space default outside a personal Local Deployment", () => {
    const view = renderManual({ isAdmin: true, members: 1 });
    expect(button(view, "Only me")).toBeTruthy();
    // An Admin outside solo Local still starts with a Space package preview.
    expect(view.container.querySelector('form[data-form="mcp-url-preview"]')).toBeTruthy();
    flush(() => fireEvent.click(button(view, "Only me")));
    expect(view.container.querySelector('form[data-form="mcp-add"]')).toBeTruthy();
  });
});
