import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { type ComponentProps, createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { SettingsSectionHead } from "./SettingsDialog";
import UsageWorkbench from "./UsageWorkbench";

type Props = ComponentProps<typeof UsageWorkbench>;

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };

function defaults(overrides: Partial<Props> = {}): Props {
  return {
    shown: true,
    initialScope: undefined,
    soloLocal: false,
    administers: true,
    multiMember: true,
    onHead: undefined,
    account,
    computeSupported: false,
    isLocalDeployment: false,
    busy: false,
    usagePeriod: "month",
    myUsageKind: "all",
    myUsage: null,
    myUsageStatus: "ready",
    onRefreshMyUsage: async () => {},
    onOpenPersonalModels: undefined,
    spaceUsagePeriod: "month",
    spaceUsage: null,
    spaceUsageStatus: "ready",
    spaceQuota: null,
    spaceQuotaStatus: "ready",
    onRefreshSpaceUsage: async () => {},
    onRefreshSpaceQuota: async () => {},
    onSetSpaceQuotaDefault: async () => true,
    onSetSpaceQuotaMember: async () => true,
    onOpenModels: () => {},
    ...overrides,
  };
}

function renderWorkbench(overrides: Partial<Props> = {}) {
  const props = defaults(overrides);
  const view = render(() => <UsageWorkbench {...props} />);
  return { ...view, props };
}

function scopeSwitch(view: { container: HTMLElement }) {
  return view.container.querySelector<HTMLElement>(".settings-workbench__scope");
}

function press(element: Element) {
  fireEvent.click(element);
  flush();
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("UsageWorkbench scope switch", () => {
  it("keeps the Models receipt off the Compute-only filter and reads only Space costs", async () => {
    const onRefreshMyUsage = vi.fn(async () => {});
    const onRefreshSpaceUsage = vi.fn(async () => {});
    const onRefreshSpaceQuota = vi.fn(async () => {});
    const view = renderWorkbench({
      modelOnly: true,
      myUsageKind: "compute",
      onRefreshMyUsage,
      onRefreshSpaceUsage,
      onRefreshSpaceQuota,
    });
    await waitFor(() => expect(onRefreshMyUsage).toHaveBeenCalledWith(undefined, "all"));
    expect(view.container.querySelectorAll(".usage-period")).toHaveLength(1);
    expect(view.container.querySelector(".personal-usage")).toBeNull();
    press(view.getByRole("button", { name: "Space usage" }));
    await waitFor(() => expect(onRefreshSpaceUsage).toHaveBeenCalledTimes(1));
    expect(onRefreshSpaceQuota).not.toHaveBeenCalled();
    expect(view.container.querySelector(".space-usage")).toBeNull();
  });

  it("offers the switch only to an Admin in a Space with other Members", () => {
    const view = renderWorkbench();
    const group = within(view.getByRole("group", { name: "Usage shown" }));
    expect(group.getByRole("button", { name: "My usage" })).toBeTruthy();
    expect(group.getByRole("button", { name: "Space usage & limits" })).toBeTruthy();
    expect(view.container.querySelector(".personal-usage")).toBeTruthy();
    expect(view.container.querySelector(".space-usage")).toBeNull();
    view.unmount();

    const solo = renderWorkbench({ soloLocal: true });
    expect(scopeSwitch(solo)).toBeNull();
    expect(solo.container.querySelector(".personal-usage")).toBeTruthy();
    solo.unmount();

    const member = renderWorkbench({ administers: false });
    expect(scopeSwitch(member)).toBeNull();
    member.unmount();

    const single = renderWorkbench({ multiMember: false });
    expect(scopeSwitch(single)).toBeNull();
    single.unmount();

    const hidden = renderWorkbench({ shown: false });
    expect(scopeSwitch(hidden)).toBeNull();
    expect(hidden.container.querySelector(".personal-usage")).toBeNull();
    expect(hidden.container.querySelector(".space-usage")).toBeNull();
  });

  it("keeps a reader without the Space scope on Personal usage", () => {
    const view = renderWorkbench({ initialScope: "space", multiMember: false });
    expect(scopeSwitch(view)).toBeNull();
    expect(view.container.querySelector(".personal-usage")).toBeTruthy();
    expect(view.container.querySelector(".space-usage")).toBeNull();
  });

  it("switches panes, names the head of the active pane, and requests the Space bill on entry", async () => {
    const onRefreshSpaceUsage = vi.fn(async (_period?: string) => {});
    const onRefreshSpaceQuota = vi.fn(async () => {});
    const [head, setHead] = createSignal<SettingsSectionHead | null>(null);
    const view = renderWorkbench({
      onHead: setHead,
      onRefreshSpaceUsage,
      onRefreshSpaceQuota,
    });
    await waitFor(() => expect(head()?.action).toBeTruthy());
    expect(view.container.querySelector(".personal-usage")).toBeTruthy();
    expect(view.container.querySelector(".space-usage")).toBeNull();

    press(view.getByRole("button", { name: "Space usage & limits" }));
    await waitFor(() => expect(view.container.querySelector(".space-usage")).toBeTruthy());
    expect(view.container.querySelector(".personal-usage")).toBeNull();
    expect(onRefreshSpaceUsage).toHaveBeenCalledTimes(1);
    expect(onRefreshSpaceUsage).toHaveBeenCalledWith();
    expect(onRefreshSpaceQuota).toHaveBeenCalledTimes(1);
    // The Space pane owns the fixed head's period control now.
    await waitFor(() => expect(head()?.action).toBeTruthy());
    expect(
      view.getByRole("button", { name: "Space usage & limits" }).getAttribute("aria-pressed"),
    ).toBe("true");

    press(view.getByRole("button", { name: "My usage" }));
    await waitFor(() => expect(view.container.querySelector(".personal-usage")).toBeTruthy());
    expect(view.container.querySelector(".space-usage")).toBeNull();
    await waitFor(() => expect(head()?.action).toBeTruthy());
    expect(onRefreshSpaceUsage).toHaveBeenCalledTimes(1);
    expect(onRefreshSpaceQuota).toHaveBeenCalledTimes(1);

    press(view.getByRole("button", { name: "Space usage & limits" }));
    await waitFor(() => expect(onRefreshSpaceUsage).toHaveBeenCalledTimes(2));
    expect(onRefreshSpaceQuota).toHaveBeenCalledTimes(2);
  });

  it("opens a direct Space link on the Space scope and requests nothing until the next switch", async () => {
    const onRefreshSpaceUsage = vi.fn(async () => {});
    const onRefreshSpaceQuota = vi.fn(async () => {});
    const [head, setHead] = createSignal<SettingsSectionHead | null>(null);
    const view = renderWorkbench({
      initialScope: "space",
      onHead: setHead,
      onRefreshSpaceUsage,
      onRefreshSpaceQuota,
    });
    await waitFor(() => expect(view.container.querySelector(".space-usage")).toBeTruthy());
    await waitFor(() => expect(head()?.action).toBeTruthy());
    expect(view.container.querySelector(".personal-usage")).toBeNull();
    // The settings model reads a direct Space address, not the switch.
    expect(onRefreshSpaceUsage).not.toHaveBeenCalled();
    expect(onRefreshSpaceQuota).not.toHaveBeenCalled();

    press(view.getByRole("button", { name: "My usage" }));
    await waitFor(() => expect(view.container.querySelector(".personal-usage")).toBeTruthy());
    expect(onRefreshSpaceUsage).not.toHaveBeenCalled();

    press(view.getByRole("button", { name: "Space usage & limits" }));
    await waitFor(() => expect(onRefreshSpaceUsage).toHaveBeenCalledTimes(1));
    expect(onRefreshSpaceQuota).toHaveBeenCalledTimes(1);
  });
});
