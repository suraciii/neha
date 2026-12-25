import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale, t } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import type { Account, Space } from "../model/hostTypes";
import { createSpaceActions, type SpaceActionDeps } from "../model/spaceActions";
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

function props(
  actions: SpacesHomeActions,
  state: Partial<SpacesHomeProps["state"]> = {},
): SpacesHomeProps {
  return {
    state: {
      account,
      spaces: [space],
      spacesLoaded: true,
      ownedSpaceCount: 0,
      busy: false,
      canCreate: true,
      singleOrigin: false,
      canSetCustomDomain: false,
      spaceName: "",
      spaceAddress: "",
      spaceAddressError: null,
      spaceCustomHost: "",
      spaceCustomHostError: null,
      emailVerification: false,
      initialCreditEnabled: false,
      emailCode: "",
      emailCodeSent: false,
      emailCodeBusy: null,
      emailVerificationError: null,
      ...state,
    },
    actions,
    refs: { setSpacesHeading: () => {}, setEmailCodeInput: () => {} },
    domain: "example.test",
    origin: "https://example.test",
  };
}

function answer(body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { "content-type": "application/json" },
  });
}

function actionDeps(overrides: Partial<SpaceActionDeps> = {}): SpaceActionDeps {
  return {
    busy: () => false,
    withBusy: (action) => action(),
    ownsSpace: () => false,
    setSpaces: () => {},
    setAdminSpaces: () => {},
    setNotice: () => {},
    setError: () => {},
    loadSpaces: async () => {},
    refs: {},
    ...overrides,
  };
}

function spaceActions(overrides: Partial<SpaceActionDeps> = {}) {
  return createSpaceActions(actionDeps(overrides));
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
    const actions = spaceActions();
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

describe("a Space card's owner menu", () => {
  const ownedSpace: Space = {
    ...space,
    owner_account_id: "a1",
    role: "owner",
  };

  function ownerActions() {
    const actions = spaceActions({ ownsSpace: () => true });
    return { ...spacesHomeActions(actions), ownsSpace: () => true };
  }

  it("keeps the ellipsis and Delete Space off a SingleOrigin Hosted Space", () => {
    const view = render(() => (
      <SpacesHome
        {...props(ownerActions(), { spaces: [ownedSpace], ownedSpaceCount: 1, singleOrigin: true })}
      />
    ));

    const row = view.baseElement.querySelector<HTMLElement>("li.host__space");
    if (!row) throw new Error("the Space card is missing");
    expect(row.textContent).not.toContain("Delete Space");
    expect(row.querySelector('[aria-haspopup="menu"]')).toBeNull();
    expect(view.getByRole("button", { name: t("console.spaces.settings") })).toBeTruthy();
    expect(view.getByRole("button", { name: t("console.spaces.open") })).toBeTruthy();
  });

  it("keeps Delete Space in the Owner's menu on a subdomain Deployment", async () => {
    const view = render(() => (
      <SpacesHome {...props(ownerActions(), { spaces: [ownedSpace], ownedSpaceCount: 1 })} />
    ));

    const row = view.baseElement.querySelector<HTMLElement>("li.host__space");
    if (!row) throw new Error("the Space card is missing");
    const trigger = row.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]');
    if (!trigger) throw new Error("the actions menu trigger is missing");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector(".action-menu")).toBeTruthy());
    expect(document.body.textContent).toContain(t("console.space_delete.action"));
  });
});

describe("first Space creation", () => {
  const createdSpace: Space = {
    ...space,
    id: "space-new",
    owner_account_id: account.id,
    address: "ada",
    name: "Ada's Space",
    role: "owner",
    url: "https://ada.example.test/",
  };

  function home(actions: ReturnType<typeof createSpaceActions>, spaces: Space[] = []) {
    return render(() => (
      <SpacesHome
        {...props(spacesHomeActions(actions), {
          spaces,
          spacesLoaded: true,
          spaceName: actions.spaceName(),
          spaceAddress: actions.spaceAddress(),
          spaceAddressError: actions.spaceAddressError(),
        })}
      />
    ));
  }

  it("does not flash an empty state or a creation card before the list is ready", () => {
    const actions = spaceActions();
    const view = render(() => (
      <SpacesHome
        {...props(spacesHomeActions(actions), {
          spaces: [],
          spacesLoaded: false,
          spaceName: actions.spaceName(),
          spaceAddress: actions.spaceAddress(),
          spaceAddressError: actions.spaceAddressError(),
        })}
      />
    ));

    expect(view.queryByText(t("console.spaces.empty"))).toBeNull();
    expect(view.queryByRole("button", { name: t("console.create.start") })).toBeNull();
    expect(view.baseElement.querySelector(".host__create")).toBeNull();
  });

  it("opens directly on a prefilled creation card without Cancel and keeps later edits", async () => {
    const actions = spaceActions();
    const [loaded, setLoaded] = createSignal(false);
    const view = render(() => (
      <SpacesHome
        {...props(spacesHomeActions(actions), {
          spaces: [],
          spacesLoaded: loaded(),
          spaceName: actions.spaceName(),
          spaceAddress: actions.spaceAddress(),
          spaceAddressError: actions.spaceAddressError(),
        })}
      />
    ));

    expect(view.baseElement.querySelector(".host__create")).toBeNull();
    setLoaded(true);

    const name = await waitFor(() => view.getByLabelText<HTMLInputElement>("Name"));
    await waitFor(() => expect(name.value).toBe("Ada's Space"));
    expect(view.queryByText(t("console.spaces.empty"))).toBeNull();
    expect(view.queryByRole("button", { name: t("common.cancel") })).toBeNull();
    expect(view.getByRole("button", { name: t("console.create.start") })).toBeTruthy();
    expect(view.queryByLabelText("Address")).toBeNull();
    flush(() => fireEvent.click(view.getByRole("button", { name: t("console.create.url_edit") })));
    expect(view.baseElement.querySelector(".host__address-domain")?.textContent).toBe(
      ".example.test",
    );

    flush(() => fireEvent.input(name, { target: { value: "My own name" } }));
    setLoaded(false);
    setLoaded(true);
    await waitFor(() => expect(name.value).toBe("My own name"));
  });

  it("normalizes the address and explains invalid syntax without losing focus", async () => {
    const actions = spaceActions();
    const fetchSpy = vi.spyOn(globalThis, "fetch");
    const view = home(actions);
    flush(() => fireEvent.click(view.getByRole("button", { name: t("console.create.url_edit") })));
    const address = view.getByLabelText<HTMLInputElement>("Address");
    address.focus();
    expect(address.hasAttribute("pattern")).toBe(false);

    flush(() => fireEvent.input(address, { target: { value: "  My--Space  " } }));
    await waitFor(() => expect(address.value).toBe("my--space"));
    expect(view.getByText("https://my--space.example.test")).toBeTruthy();
    flush(() => fireEvent.submit(address.closest("form") as HTMLFormElement));

    const message = t("console.create.address_hyphens");
    await waitFor(() => expect(view.getByText(message)).toBeTruthy());
    expect(address.getAttribute("aria-invalid")).toBe("true");
    const describedBy = address.getAttribute("aria-describedby") ?? "";
    expect(describedBy).not.toBe("");
    expect(document.getElementById(describedBy)?.textContent).toContain(message);
    expect(document.activeElement).toBe(address);
    expect(fetchSpy).not.toHaveBeenCalled();
  });

  it("previews the full Space URL with the deployment's scheme and port", async () => {
    const actions = spaceActions();
    const view = render(() => (
      <SpacesHome
        {...props(spacesHomeActions(actions), {
          spaces: [],
          spacesLoaded: true,
          spaceName: actions.spaceName(),
          spaceAddress: actions.spaceAddress(),
          spaceAddressError: actions.spaceAddressError(),
        })}
        domain="localhost"
        origin="http://localhost:7357"
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: t("console.create.url_edit") })));
    const address = view.getByLabelText<HTMLInputElement>("Address");
    flush(() => fireEvent.input(address, { target: { value: "Casey" } }));
    await waitFor(() => expect(address.value).toBe("casey"));
    expect(view.getByText("http://casey.localhost:7357")).toBeTruthy();
  });

  it("keeps a long display name's prefilled Space name within the server limit", async () => {
    const actions = spaceActions();
    const view = render(() => (
      <SpacesHome
        {...props(spacesHomeActions(actions), {
          account: { ...account, display_name: "A".repeat(64) },
          spaces: [],
          spacesLoaded: true,
          spaceName: actions.spaceName(),
          spaceAddress: actions.spaceAddress(),
          spaceAddressError: actions.spaceAddressError(),
        })}
      />
    ));
    const name = await waitFor(() => view.getByLabelText<HTMLInputElement>("Name"));
    await waitFor(() => expect(name.value).toBe(`${"A".repeat(56)}'s Space`));
    expect(name.value).toHaveLength(64);
    expect(name.getAttribute("maxlength")).toBe("64");
  });

  it("keeps the existing join empty state when the Account has no quota", () => {
    const actions = spaceActions();
    const view = render(() => (
      <SpacesHome
        {...props(spacesHomeActions(actions), {
          account: { ...account, space_quota: 0 },
          spaces: [],
          spacesLoaded: true,
          spaceName: actions.spaceName(),
          spaceAddress: actions.spaceAddress(),
          spaceAddressError: actions.spaceAddressError(),
        })}
      />
    ));

    expect(view.getByText(t("console.spaces.emptyJoin"))).toBeTruthy();
    expect(view.baseElement.querySelector(".host__create")).toBeNull();
    expect(view.queryByRole("button", { name: t("console.create.start") })).toBeNull();
  });

  it("creates once and enters the returned Space immediately", async () => {
    const requests: { url: string; method: string }[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      requests.push({ url, method });
      if (url === "/api/host/spaces" && method === "POST") {
        return answer({ space: createdSpace });
      }
      if (url === "/api/host/spaces/space-new/enter" && method === "POST") {
        return answer({ url: "https://ada.example.test/__auth?code=handoff" });
      }
      throw new Error(`unexpected request ${method} ${url}`);
    });
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const view = home(spaceActions());

    flush(() =>
      fireEvent.submit(view.baseElement.querySelector(".host__create form") as HTMLFormElement),
    );

    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith("https://ada.example.test/__auth?code=handoff"),
    );
    expect(requests.filter((request) => request.url === "/api/host/spaces")).toHaveLength(1);
    expect(requests).toContainEqual({
      url: "/api/host/spaces/space-new/enter",
      method: "POST",
    });
  });

  it("falls back to the created Space after an enter failure without creating twice", async () => {
    const [spaces, setSpaces] = createSignal<Space[]>([]);
    const loadSpaces = vi.fn(async () => {
      setSpaces([createdSpace]);
    });
    const setError = vi.fn();
    const creates: string[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      if (url === "/api/host/spaces" && method === "POST") {
        creates.push(url);
        return answer({ space: createdSpace });
      }
      if (url === "/api/host/spaces/space-new/enter" && method === "POST") {
        return new Response(
          JSON.stringify({ code: "unavailable", message: "the Space is still starting" }),
          { status: 503, headers: { "content-type": "application/json" } },
        );
      }
      throw new Error(`unexpected request ${method} ${url}`);
    });
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const actions = spaceActions({ setSpaces, loadSpaces, setError });
    const view = render(() => (
      <SpacesHome
        {...props(spacesHomeActions(actions), {
          spaces: spaces(),
          spacesLoaded: true,
          spaceName: actions.spaceName(),
          spaceAddress: actions.spaceAddress(),
          spaceAddressError: actions.spaceAddressError(),
        })}
      />
    ));

    flush(() =>
      fireEvent.submit(view.baseElement.querySelector(".host__create form") as HTMLFormElement),
    );

    await waitFor(() => expect(setError).toHaveBeenCalledWith(t("console.create.enter_failed")));
    expect(creates).toHaveLength(1);
    expect(loadSpaces).toHaveBeenCalledTimes(1);
    expect(assign).not.toHaveBeenCalled();
    expect(view.getByText("Ada's Space")).toBeTruthy();
    expect(view.getByRole("button", { name: t("console.spaces.open") })).toBeTruthy();
    expect(view.baseElement.querySelector(".host__create")).toBeNull();
  });

  it("keeps the draft and shows a taken address beside its field", async () => {
    const creates: string[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      if (url === "/api/host/spaces" && init?.method === "POST") {
        creates.push(url);
        return new Response(
          JSON.stringify({ code: "forbidden", message: "that Space address is taken" }),
          { status: 403, headers: { "content-type": "application/json" } },
        );
      }
      throw new Error(`unexpected request ${String(input)}`);
    });
    const view = home(spaceActions());
    const name = view.getByLabelText<HTMLInputElement>("Name");
    flush(() => fireEvent.click(view.getByRole("button", { name: t("console.create.url_edit") })));
    const address = view.getByLabelText<HTMLInputElement>("Address");
    flush(() => fireEvent.input(address, { target: { value: "taken" } }));
    flush(() => fireEvent.submit(address.closest("form") as HTMLFormElement));

    await waitFor(() => expect(view.getByText(t("console.create.address_taken"))).toBeTruthy());
    expect(name.value).toBe("Ada's Space");
    expect(address.value).toBe("taken");
    expect(creates).toHaveLength(1);
  });

  it("keeps the form and focus when creation is temporarily unavailable", async () => {
    const setError = vi.fn();
    vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(
        JSON.stringify({ code: "space_creation_unavailable", message: "try again later" }),
        { status: 503, headers: { "content-type": "application/json" } },
      ),
    );
    const view = home(spaceActions({ setError }));
    const name = view.getByLabelText<HTMLInputElement>("Name");
    flush(() => fireEvent.click(view.getByRole("button", { name: t("console.create.url_edit") })));
    const address = view.getByLabelText<HTMLInputElement>("Address");
    flush(() => fireEvent.input(address, { target: { value: "My-Space" } }));
    address.focus();
    flush(() => fireEvent.submit(address.closest("form") as HTMLFormElement));

    await waitFor(() => expect(setError).toHaveBeenCalledWith(t("console.create.unavailable")));
    expect(view.baseElement.querySelector(".host__create form")).not.toBeNull();
    expect(name.value).toBe("Ada's Space");
    expect(address.value).toBe("my-space");
    expect(document.activeElement).toBe(address);
  });

  it("previews the server-suggested address, submits it directly, and retries cleanly on a concurrent race", async () => {
    const postedBodies: Record<string, unknown>[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      if (url === "/api/host/spaces" && init?.method === "POST") {
        const body = JSON.parse(String(init.body ?? "{}")) as Record<string, unknown>;
        postedBodies.push(body);
        if (postedBodies.length === 1) {
          return new Response(
            JSON.stringify({ code: "forbidden", message: "that Space address is taken" }),
            { status: 409, headers: { "content-type": "application/json" } },
          );
        }
        return answer({ space: createdSpace });
      }
      if (url === "/api/host/spaces/space-new/enter" && init?.method === "POST") {
        return answer({ url: "https://ada.example.test/__auth?code=handoff" });
      }
      throw new Error(`unexpected request ${url}`);
    });
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const actions = spaceActions({ suggestedAddress: () => "ada" });
    const view = render(() => (
      <SpacesHome
        {...props(spacesHomeActions(actions), {
          spaces: [],
          spacesLoaded: true,
          suggestedAddress: "ada",
          firstSpaceFocus: true,
          spaceName: actions.spaceName(),
          spaceAddress: actions.spaceAddress(),
          spaceAddressError: actions.spaceAddressError(),
        })}
      />
    ));

    expect(view.getByText("ada.example.test")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: t("console.create.start") })));

    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith("https://ada.example.test/__auth?code=handoff"),
    );
    expect(postedBodies).toEqual([
      { name: "Ada's Space", address: "ada" },
      { name: "Ada's Space" },
    ]);
  });

  it("keeps verification button quiet on first Space creation and offers Open Invitations at zero quota", () => {
    const openInvitations = vi.fn();
    const actions = spaceActions();
    const first = render(() => (
      <SpacesHome
        {...props(
          { ...spacesHomeActions(actions), openInvitations },
          {
            account: { ...account, email_verified: false },
            spaces: [],
            spacesLoaded: true,
            emailVerification: true,
            firstSpaceFocus: true,
            canJoinInvitations: true,
            spaceName: actions.spaceName(),
            spaceAddress: actions.spaceAddress(),
            spaceAddressError: actions.spaceAddressError(),
          },
        )}
      />
    ));
    expect(first.getByRole("button", { name: t("console.verify.send") }).className).toContain(
      "btn--quiet",
    );
    expect(first.getByRole("button", { name: t("console.create.start") }).className).toContain(
      "btn--primary",
    );
    flush(() =>
      fireEvent.click(first.getByRole("button", { name: t("console.create.join_action") })),
    );
    expect(openInvitations).toHaveBeenCalledTimes(1);
    cleanup();

    const zero = render(() => (
      <SpacesHome
        {...props(
          { ...spacesHomeActions(actions), openInvitations },
          {
            account: { ...account, space_quota: 0 },
            spaces: [],
            spacesLoaded: true,
            canJoinInvitations: true,
            spaceName: actions.spaceName(),
            spaceAddress: actions.spaceAddress(),
            spaceAddressError: actions.spaceAddressError(),
          },
        )}
      />
    ));
    flush(() =>
      fireEvent.click(zero.getByRole("button", { name: t("console.spaces.openInvitations") })),
    );
    expect(openInvitations).toHaveBeenCalledTimes(2);
  });

  it("lets an Operator configure an optional custom domain when enabled and shows Space card host from url", async () => {
    const customSpace: Space = {
      ...createdSpace,
      address: "team",
      name: "Core Team",
      custom_host: "team.corp.example",
      url: "https://team.corp.example/",
    };
    const postedBodies: unknown[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = String(input);
      if (url === "/api/host/spaces" && init?.method === "POST") {
        postedBodies.push(JSON.parse(String(init.body ?? "{}")));
        return answer({ space: customSpace });
      }
      if (url === "/api/host/spaces/space-new/enter" && init?.method === "POST") {
        return answer({ url: "https://team.corp.example/__auth?code=handoff" });
      }
      throw new Error(`unexpected request ${init?.method ?? "GET"} ${url}`);
    });
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const actions = spaceActions();
    const operatorAccount: Account = { ...account, is_operator: true };
    const view = render(() => (
      <SpacesHome
        {...props(spacesHomeActions(actions), {
          account: operatorAccount,
          spaces: [customSpace],
          spacesLoaded: true,
          canSetCustomDomain: true,
          spaceName: actions.spaceName(),
          spaceAddress: actions.spaceAddress(),
          spaceAddressError: actions.spaceAddressError(),
          spaceCustomHost: actions.spaceCustomHost(),
          spaceCustomHostError: actions.spaceCustomHostError(),
        })}
      />
    ));

    // Existing card renders the custom host from space.url rather than address.domain.
    expect(view.getByText("team.corp.example")).toBeTruthy();

    flush(() => fireEvent.click(view.getByRole("button", { name: t("console.create.title") })));
    const nameInput = view.getByLabelText<HTMLInputElement>(t("console.create.name"));
    flush(() => fireEvent.input(nameInput, { target: { value: "Ada's Space" } }));
    const domainInput = view.getByLabelText<HTMLInputElement>(t("console.create.custom_domain"));
    flush(() => fireEvent.input(domainInput, { target: { value: "Team.Corp.Example" } }));
    flush(() => fireEvent.submit(domainInput.closest("form") as HTMLFormElement));

    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith("https://team.corp.example/__auth?code=handoff"),
    );
    expect(postedBodies).toEqual([
      {
        name: "Ada's Space",
        custom_host: "team.corp.example",
      },
    ]);
  });
});

// The card's settings action with the handlers the Console's other actions
// leave alone: this test only reads the one it presses.
function spacesHomeActions(actions: ReturnType<typeof createSpaceActions>): SpacesHomeActions {
  return {
    setSpaceName: actions.setSpaceName,
    setSpaceAddress: actions.setSpaceAddress,
    setSpaceCustomHost: actions.setSpaceCustomHost,
    setEmailCode: () => {},
    setEmailVerificationError: () => {},
    ownsSpace: () => false,
    create: actions.create,
    requestEmailCode: async () => true,
    verifyEmail: () => {},
    requestDeleteSpace: () => {},
    requestLeaveSpace: () => {},
    open: () => {},
    openSettings: actions.openSettings,
  };
}
