import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale, t } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import type { Account, Space } from "../model/hostTypes";
import { createSpaceActions } from "../model/spaceActions";
import SpacesHome, { type SpacesHomeActions, type SpacesHomeProps } from "./SpacesHome";

const account: Account = {
  id: "a1",
  email: "ada@example.test",
  username: null,
  email_verified: true,
  display_name: "Ada",
  is_operator: false,
  space_quota: 1,
  status: "active",
  created_at: 0,
};

// A Space this Account is only a Member of: the settings action belongs to
// every role, not only the Owner's menu.
const space: Space = {
  id: "s1",
  owner_account_id: "a2",
  address: "shared",
  name: "Shared Work",
  status: "active",
  role: "member",
  url: "https://shared.example.test/",
  created_at: 0,
  deleted_at: null,
};

function props(actions: SpacesHomeActions): SpacesHomeProps {
  return {
    state: {
      account,
      spaces: [space],
      ownedSpaceCount: 0,
      busy: false,
      canCreate: true,
      singleOrigin: false,
      spaceName: "",
      spaceAddress: "",
      emailVerification: false,
      initialCreditEnabled: false,
      emailCode: "",
      emailCodeSent: false,
      emailCodeBusy: null,
      emailVerificationError: null,
    },
    actions,
    refs: { setSpacesHeading: () => {}, setEmailCodeInput: () => {} },
    domain: "example.test",
    origin: window.location.origin,
  };
}

function answer(body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { "content-type": "application/json" },
  });
}

beforeEach(() => {
  setLocale("en-US");
  history.replaceState({}, "", "/console/spaces");
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  history.replaceState({}, "", "/");
});

describe("a Space card's settings action", () => {
  it("enters the Space at its Settings and follows the answer's URL", async () => {
    const actions = createSpaceActions({
      busy: () => false,
      withBusy: (action) => action(),
      ownsSpace: () => false,
      setSpaces: () => {},
      setAdminSpaces: () => {},
      setNotice: () => {},
      loadSpaces: async () => {},
      refs: {},
    });
    const requests: { url: string; init?: RequestInit }[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      requests.push({ url: String(input), init });
      return answer({ url: "https://shared.example.test/__auth?code=handoff&to=settings" });
    });
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const view = render(() => <SpacesHome {...props(spacesHomeActions(actions))} />);

    fireEvent.click(view.getByRole("button", { name: t("console.spaces.settings") }));

    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith(
        "https://shared.example.test/__auth?code=handoff&to=settings",
      ),
    );
    const enter = requests.find((request) => request.url === "/api/host/spaces/s1/enter");
    expect(enter).toBeDefined();
    expect(enter?.init?.method).toBe("POST");
    expect(JSON.parse(String(enter?.init?.body))).toEqual({ destination: "settings" });
  });
});

// The card's settings action with the handlers the Console's other actions
// leave alone: this test only reads the one it presses.
function spacesHomeActions(actions: ReturnType<typeof createSpaceActions>): SpacesHomeActions {
  return {
    setSpaceName: actions.setSpaceName,
    setSpaceAddress: actions.setSpaceAddress,
    setEmailCode: () => {},
    setEmailVerificationError: () => {},
    ownsSpace: () => false,
    create: async () => false,
    requestEmailCode: async () => true,
    verifyEmail: () => {},
    requestDeleteSpace: () => {},
    requestLeaveSpace: () => {},
    open: () => {},
    openSettings: actions.openSettings,
  };
}
