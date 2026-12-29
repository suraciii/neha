import { expect, it } from "vitest";
import { hostEndpoints, spaceEndpoints } from "@/generated/endpoints";

it("keeps screen and sign-in identifiers in a single path segment", () => {
  expect(spaceEndpoints.screensByBot("one/two?x#y")).toBe("/api/screens/one%2Ftwo%3Fx%23y");
  expect(hostEndpoints.oauthByProviderStart("a%2Fb")).toBe("/api/host/oauth/a%252Fb/start");
});
