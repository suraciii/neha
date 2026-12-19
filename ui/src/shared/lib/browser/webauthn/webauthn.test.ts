import { describe, expect, it } from "vitest";

import { decodeOptions } from "./webauthn";

describe("decodeOptions", () => {
  it("decodes the User entity and both credential arrays", () => {
    const options = decodeOptions<Record<string, unknown>>({
      challenge: "AQID",
      user: { id: "BAUG", name: "Ada" },
      allowCredentials: [{ id: "BwgJ", type: "public-key" }],
      excludeCredentials: [{ id: "CgsM", type: "public-key" }],
      rp: { id: "chat.example.org" },
      userVerification: "required",
    });

    // The exact bytes, so an empty or shifted decode cannot pass.
    expect(Array.from(options.challenge as Uint8Array)).toEqual([1, 2, 3]);
    expect(Array.from((options.user as { id: Uint8Array }).id)).toEqual([4, 5, 6]);
    expect(Array.from((options.allowCredentials as { id: Uint8Array }[])?.[0]?.id ?? [])).toEqual([
      7, 8, 9,
    ]);
    expect(Array.from((options.excludeCredentials as { id: Uint8Array }[])?.[0]?.id ?? [])).toEqual(
      [10, 11, 12],
    );
    // A relying party identifier is a domain, not bytes, and stays one.
    expect((options.rp as { id: unknown }).id).toBe("chat.example.org");
  });
});
