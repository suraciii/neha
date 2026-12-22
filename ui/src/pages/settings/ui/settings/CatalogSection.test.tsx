import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { CatalogStatus } from "@/shared/api";
import CatalogSection from "./CatalogSection";

const catalog: CatalogStatus = {
  source: "https://models.dev/api.json",
  builtin: false,
  etag: "etag-1",
  fetched_at: 1_763_636_800,
  checked_at: 1_763_640_400,
  age_seconds: 3_600,
  stale: false,
  provider_count: 42,
  model_count: 900,
  cache_path: "/tmp/catalog.json",
};

afterEach(cleanup);

function renderSection(overrides: Partial<Parameters<typeof CatalogSection>[0]> = {}) {
  const onCatalog = vi.fn(async () => true);
  const onRefresh = vi.fn(async () => undefined);
  const onNote = vi.fn();
  const view = render(() => (
    <CatalogSection
      catalog={catalog}
      status="ready"
      admin={true}
      busy={false}
      onCatalog={onCatalog}
      onRefresh={onRefresh}
      onNote={onNote}
      {...overrides}
    />
  ));
  return { view, onCatalog, onRefresh, onNote };
}

describe("CatalogSection", () => {
  it("folds with the shared Disclosure and keeps Refresh as a trigger-row action", async () => {
    const { view, onCatalog, onNote } = renderSection();
    const toggle = view.container.querySelector<HTMLElement>(".model-catalog__toggle");
    if (!toggle) throw new Error("no catalog toggle");
    expect(toggle.tagName).toBe("SUMMARY");
    expect(toggle.classList.contains("disclosure__trigger")).toBe(true);
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(toggle.getAttribute("aria-controls")).toBe("model-catalog");
    expect(view.container.querySelector("#model-catalog")).toBeNull();

    // Refresh stays beside the Disclosure trigger, never nested inside the
    // summary, and a press on it never opens the fold.
    const refresh = view.getByRole("button", { name: "Refresh catalog" });
    expect(refresh.closest(".model-catalog__line")).toBeTruthy();
    expect(toggle.contains(refresh)).toBe(false);
    flush(() => fireEvent.click(refresh));
    await waitFor(() => expect(onCatalog).toHaveBeenCalledTimes(1));
    expect(onNote).toHaveBeenCalledWith("settings.catalog.updated");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(view.container.querySelector("#model-catalog")).toBeNull();

    // The summary itself, pointer or keyboard, owns the fold.
    flush(() => fireEvent.click(toggle));
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(view.container.querySelector("#model-catalog")).toBeTruthy();
    flush(() => fireEvent.keyDown(toggle, { key: "Enter" }));
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(view.container.querySelector("#model-catalog")).toBeNull();
    flush(() => fireEvent.keyDown(toggle, { key: " " }));
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
  });

  it("shows Refresh only to an Admin and keeps the catalog details readable", () => {
    const { view } = renderSection({ admin: false });
    expect(view.queryByRole("button", { name: "Refresh catalog" })).toBeNull();
    const toggle = view.container.querySelector(".model-catalog__toggle");
    if (!toggle) throw new Error("no catalog toggle");
    flush(() => fireEvent.click(toggle));
    const body = view.container.querySelector("#model-catalog");
    expect(body?.textContent).toContain("https://models.dev/api.json");
    expect(body?.textContent).toContain("42");
    expect(body?.textContent).toContain("900");
  });

  it("shows a loading state and blocks re-entry while Refresh is in flight", async () => {
    let settle: ((ok: boolean) => void) | undefined;
    const onCatalog = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          settle = resolve;
        }),
    );
    const { view, onNote } = renderSection({ busy: false, onCatalog });
    const refresh = view.getByRole("button", { name: "Refresh catalog" }) as HTMLButtonElement;
    flush(() => fireEvent.click(refresh));
    expect(onCatalog).toHaveBeenCalledTimes(1);
    expect(refresh.disabled).toBe(true);
    expect(refresh.getAttribute("aria-busy")).toBe("true");

    flush(() => fireEvent.click(refresh));
    expect(onCatalog).toHaveBeenCalledTimes(1);

    settle?.(true);
    await waitFor(() => expect(refresh.disabled).toBe(false));
    expect(refresh.getAttribute("aria-busy")).toBeNull();
    expect(onNote).toHaveBeenCalledWith("settings.catalog.updated");
  });
});
