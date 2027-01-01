import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  assembleExportHtml,
  clearWidgetAssetCache,
  ISOLATED_WIDGET_SCROLLBAR_CSS,
  loadWidgetAssets,
} from "./widgetAssets";

describe("loadWidgetAssets", () => {
  beforeEach(() => {
    clearWidgetAssetCache();
  });

  afterEach(() => {
    clearWidgetAssetCache();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("uses thin-scrollbar CSS for isolated widgets without fetching base.css", async () => {
    const fetchMock = vi.fn();
    vi.stubGlobal("fetch", fetchMock);
    const input = { title: "Custom", theme: "isolated" as const };

    const assets = await loadWidgetAssets(input);

    expect(fetchMock).not.toHaveBeenCalled();
    expect(assets.baseCss).toBe(ISOLATED_WIDGET_SCROLLBAR_CSS);
    expect(assets.baseCss).toContain("scrollbar-width: thin");
    expect(assets.baseCss).not.toContain("--ground");

    const html = assembleExportHtml("<div>ok</div>", input, assets, "");
    expect(html).toContain("<style>\n* { scrollbar-width: thin; }\n</style>");
  });
});
