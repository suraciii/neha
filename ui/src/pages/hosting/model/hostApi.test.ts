import { afterEach, describe, expect, it, vi } from "vitest";
import { call } from "./hostApi";

afterEach(() => vi.restoreAllMocks());

describe("HostApi", () => {
  it("treats a 204 No Content answer as a successful null result", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(new Response(null, { status: 204 }));

    await expect(call("POST", "/api/host/spaces/s1/leave")).resolves.toBeNull();
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/spaces/s1/leave",
      expect.objectContaining({ method: "POST", credentials: "include" }),
    );
  });
});
