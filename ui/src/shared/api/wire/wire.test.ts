// @vitest-environment node

import fs from "node:fs";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { DeploymentConfig } from "@/generated/host";
import { consoleUrl, isSoloLocal, windowPreviewsOf, windowPreviewUrl } from "./wire";

interface ParityFixture {
  subdomain_labels: Array<{ label: string; valid: boolean }>;
}

const parityFixture = JSON.parse(
  fs.readFileSync(
    path.resolve(
      import.meta.dirname,
      "../../../../../crates/neha/fixtures/cross-runtime-parity.json",
    ),
    "utf8",
  ),
) as ParityFixture;

const base: DeploymentConfig = {
  initialized: true,
  ux_mode: "single",
  address_mode: "single_origin",
  require_email: false,
  email_delivery: false,
  email_otp_enabled: false,
  registration_mode: "open",
  default_space_quota: 1,
  passkey_enabled: false,
  default_space_id: null,
  root_origin: "https://neha.test",
  domain: "neha.test",
  password_login: true,
  external_providers: [],
  account: null,
};

const local = (overrides: Partial<DeploymentConfig> = {}): DeploymentConfig => ({
  ...base,
  deployment_mode: "local",
  ...overrides,
});

const hosted = (overrides: Partial<DeploymentConfig> = {}): DeploymentConfig => ({
  ...base,
  deployment_mode: "standalone",
  require_email: true,
  ...overrides,
});

describe("isSoloLocal", () => {
  it("is true for a Local Deployment with one member, even with Remote Access on", () => {
    expect(isSoloLocal(local(), 1)).toBe(true);
    expect(isSoloLocal(local(), 0)).toBe(true);
    expect(isSoloLocal(local({ connect_enabled: true }), 1)).toBe(true);
    expect(
      isSoloLocal(local({ connect_enabled: true, external_origin: "https://neha.example" }), 1),
    ).toBe(true);
  });

  it("falls back to collaboration for a historical multi-member Local Deployment", () => {
    expect(isSoloLocal(local(), 2)).toBe(false);
    expect(isSoloLocal(local({ connect_enabled: true }), 3)).toBe(false);
  });

  it("keeps collaboration for Hosted Deployments however many members they have", () => {
    expect(isSoloLocal(hosted(), 1)).toBe(false);
    expect(isSoloLocal(hosted({ deployment_mode: "cluster" }), 2)).toBe(false);
  });

  it("is false when the Deployment is not known yet", () => {
    expect(isSoloLocal(null, 1)).toBe(false);
    expect(isSoloLocal(undefined, 1)).toBe(false);
  });
});

describe("consoleUrl", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  function at(hostname: string) {
    vi.stubGlobal("window", { location: { hostname } });
  }

  it("names the Space subdomain a subdomain link leaves from", () => {
    at("work.neha.test");
    expect(consoleUrl(hosted({ address_mode: "subdomain" }), "account")).toBe(
      "https://neha.test/console/account?from=work",
    );
    expect(consoleUrl(hosted({ address_mode: "subdomain" }))).toBe(
      "https://neha.test/console?from=work",
    );
  });

  it("keeps the plain Console address on other hosts and deployment modes", () => {
    at("work.neha.test");
    expect(consoleUrl(hosted({ address_mode: "single_origin" }), "account")).toBe(
      "https://neha.test/console/account",
    );
    expect(consoleUrl(local({ address_mode: "subdomain" }), "account")).toBeNull();
    at("localhost");
    expect(consoleUrl(hosted({ address_mode: "subdomain" }), "account")).toBe(
      "https://neha.test/console/account",
    );
    at("a.b.neha.test");
    expect(consoleUrl(hosted({ address_mode: "subdomain" }), "account")).toBe(
      "https://neha.test/console/account",
    );
    at("evil-neha.test");
    expect(consoleUrl(hosted({ address_mode: "subdomain" }), "account")).toBe(
      "https://neha.test/console/account",
    );
  });

  it("matches every subdomain_labels vector from the shared golden fixture", () => {
    expect(parityFixture.subdomain_labels.length).toBeGreaterThan(0);
    for (const entry of parityFixture.subdomain_labels) {
      at(`${entry.label}.neha.test`);
      const expected = entry.valid
        ? `https://neha.test/console/account?from=${entry.label.toLowerCase()}`
        : "https://neha.test/console/account";
      expect(consoleUrl(hosted({ address_mode: "subdomain" }), "account"), entry.label).toBe(
        expected,
      );
    }
  });
});

describe("window previews", () => {
  it("maps the wire shape, deduplicates by window, sorts, and bounds the list", () => {
    const raw = [
      {
        id: "w1",
        app_name: "Notes",
        window_title: "Inbox",
        state: "acted",
        updated_at: "2026-01-01T00:00:03.000Z",
      },
      {
        id: "w1",
        app_name: "Notes",
        window_title: "Older",
        state: "observing",
        updated_at: "2026-01-01T00:00:01.000Z",
      },
      {
        app_name: "Safari",
        state: "observing",
        updated_at: "2026-01-01T00:00:04.000Z",
      },
      { app_name: "Mail", state: "acted", updated_at: "2026-01-01T00:00:05.000Z" },
      { app_name: "Calendar", state: "observing", updated_at: "2026-01-01T00:00:06.000Z" },
      { app_name: "Maps", state: "observing", updated_at: "2026-01-01T00:00:07.000Z" },
      { app_name: "", state: "observing", updated_at: "2026-01-01T00:00:08.000Z" },
      { app_name: "Bad date", state: "observing", updated_at: "not-a-date" },
    ];
    expect(windowPreviewsOf(raw)).toEqual([
      { app_name: "Maps", state: "observing", updated_at: "2026-01-01T00:00:07.000Z" },
      { app_name: "Calendar", state: "observing", updated_at: "2026-01-01T00:00:06.000Z" },
      { app_name: "Mail", state: "acted", updated_at: "2026-01-01T00:00:05.000Z" },
      { app_name: "Safari", state: "observing", updated_at: "2026-01-01T00:00:04.000Z" },
    ]);
    expect(windowPreviewsOf({ nope: true })).toEqual([]);
  });

  it("builds an authenticated same-origin route without query credentials", () => {
    expect(windowPreviewUrl("run/1", "preview 2")).toBe(
      "/api/runs/run%2F1/window-previews/preview%202",
    );
  });
});
