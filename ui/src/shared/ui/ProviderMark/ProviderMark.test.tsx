import { render } from "@solidjs/testing-library";
import { describe, expect, it } from "vitest";
import ProviderMark from "./ProviderMark";
import { PROVIDER_ICONS, resolveProviderIcon } from "./providerIcons";

describe("ProviderMark", () => {
  it("resolves catalog vendor IDs, regional/plan variants, and display names to monochrome brand marks", () => {
    expect(resolveProviderIcon("openai", "OpenAI")).not.toBeNull();
    expect(resolveProviderIcon("anthropic", "Anthropic")).not.toBeNull();
    expect(resolveProviderIcon("deepseek", "DeepSeek")).not.toBeNull();
    expect(resolveProviderIcon("siliconflow-cn", "SiliconFlow (China)")).not.toBeNull();
    expect(resolveProviderIcon("alibaba-coding-plan-cn", "Alibaba")).not.toBeNull();
    expect(resolveProviderIcon("moonshotai-cn", "Moonshot AI")).not.toBeNull();
    expect(resolveProviderIcon("kimi-code-plan-cn", "Kimi")).not.toBeNull();
    expect(resolveProviderIcon("togetherai", "My Renamed Provider")).not.toBeNull();
    expect(resolveProviderIcon("openrouter", "OpenRouter")).not.toBeNull();
    expect(resolveProviderIcon(null, "Google Gemini")).not.toBeNull();
    expect(resolveProviderIcon("microsoft", "Microsoft")).not.toBeNull();
    expect(resolveProviderIcon(null, "Microsoft Entra ID")).not.toBeNull();
    expect(resolveProviderIcon(undefined, "127.0.0.1")).toBeNull();
  });

  it("keeps every embedded SVG icon's coordinates within its declared viewBox", () => {
    for (const [key, spec] of Object.entries(PROVIDER_ICONS)) {
      const parts = spec.viewBox.split(/\s+/).map(Number);
      const width = parts[2] ?? 0;
      const height = parts[3] ?? 0;
      const bound = Math.max(width, height);
      expect(bound, `${key} viewBox`).toBeGreaterThan(0);
      const coords = spec.shapes.flatMap((shape) =>
        [...shape.d.matchAll(/-?\d+(?:\.\d+)?/g)].map((m) => Math.abs(Number(m[0]))),
      );
      expect(coords.length, `${key} paths`).toBeGreaterThan(0);
      const maxCoord = Math.max(...coords);
      expect(maxCoord, `${key} coordinate exceeds viewBox ${spec.viewBox}`).toBeLessThanOrEqual(
        bound * 1.15,
      );
    }
  });

  it("renders inline SVG brand marks for known vendors and falls back to the server icon for custom endpoints", () => {
    const known = render(() => <ProviderMark name="OpenAI" vendor="openai" size="sm" bare />);
    expect(known.container.querySelector(".provider-mark--bare")).toBeTruthy();
    expect(known.container.querySelector("svg.provider-mark__svg path")).toBeTruthy();
    known.unmount();

    const custom = render(() => <ProviderMark name="My Local Proxy" />);
    expect(custom.container.querySelector("svg.provider-mark__svg")).toBeNull();
    expect(custom.container.querySelector('use[href="/sprite.svg#i-server"]')).toBeTruthy();
    custom.unmount();

    // An identity provider without a brand mark falls back to its shield.
    const identity = render(() => (
      <ProviderMark name="Acme SSO" vendor="oidc" size="sm" bare fallback="shield" />
    ));
    expect(identity.container.querySelector("svg.provider-mark__svg")).toBeNull();
    expect(identity.container.querySelector('use[href="/sprite.svg#i-shield"]')).toBeTruthy();
    identity.unmount();
  });
});
