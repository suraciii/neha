import { cleanup, fireEvent, render } from "@solidjs/testing-library";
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
