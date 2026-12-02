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

    expect(options.challenge).toBeInstanceOf(Uint8Array);
    expect((options.user as { id: unknown }).id).toBeInstanceOf(Uint8Array);
    expect((options.allowCredentials as { id: unknown }[])?.[0]?.id).toBeInstanceOf(Uint8Array);
    expect((options.excludeCredentials as { id: unknown }[])?.[0]?.id).toBeInstanceOf(Uint8Array);
    // A relying party identifier is a domain, not bytes, and stays one.
    expect((options.rp as { id: unknown }).id).toBe("chat.example.org");
  });
});
