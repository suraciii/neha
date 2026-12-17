import { describe, expect, it } from "vitest";

import { dataAttrs } from "./dataAttrs";

describe("the shared data attribute pass-through", () => {
  it("passes only data-* keys and keeps reading the caller's props", () => {
    const props: Record<string, unknown> = {
      label: "Rename",
      title: "Rename the Bot",
      "data-action": "rename",
      "data-open": true,
      "data-empty": undefined,
    };
    const attrs = dataAttrs(props);

    expect(Object.keys(attrs)).toEqual(["data-action", "data-open", "data-empty"]);
    expect(attrs["data-action"]).toBe("rename");
    expect(attrs["data-open"]).toBe(true);
    expect(attrs["data-empty"]).toBeUndefined();

    const descriptor = Object.getOwnPropertyDescriptor(attrs, "data-action");
    expect(descriptor?.enumerable).toBe(true);
    expect(typeof descriptor?.get).toBe("function");

    // The getter tracks the caller's props instead of snapshotting the value.
    props["data-action"] = "delete";
    props["data-open"] = false;
    expect(attrs["data-action"]).toBe("delete");
    expect(attrs["data-open"]).toBe(false);
  });
});
