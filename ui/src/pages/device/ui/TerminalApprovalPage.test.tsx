import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account, Commands } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { declValue, findRules } from "@/test/cssAudit";
import { FakeCommands, space } from "@/test/fakeSpace";
import { button, drain, element, useView } from "@/test/view";
import TerminalApprovalPage from "./TerminalApprovalPage";

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };

useView();

beforeEach(() => {
  history.replaceState({}, "", "/device?code=ABCD-2345");
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

function renderPage(
  code: string | null = "ABCD-2345",
  commands: Commands = new FakeCommands() as unknown as Commands,
) {
  const onLeave = vi.fn();
  const onOpenSessions = vi.fn();
  const view = render(() => (
    <TerminalApprovalPage
      commands={commands}
      account={account}
      code={code}
      onLeave={onLeave}
      onOpenSessions={onOpenSessions}
    />
  ));
  return { view, onLeave, onOpenSessions };
}

type PreviewReply = { client: string; expires_in: number };

function controlledPreviews() {
  const inner = new FakeCommands() as unknown as Commands;
  const pending = new Map<string, { resolve: (reply: PreviewReply) => void }>();
  const commands = {
    command: (name: never, args: never, timeoutMs?: number) => {
      if (name === "device_preview") {
        const code = (args as { code: string }).code;
        return new Promise<PreviewReply>((resolve) => {
          pending.set(code, { resolve });
        });
      }
      return inner.command(name, args, timeoutMs);
    },
  } as unknown as Commands;
  return { commands, pending };
}

async function ready(view: ReturnType<typeof render>) {
  await waitFor(() => expect(button(view, "Allow").disabled).toBe(false));
  return button(view, "Allow");
}

describe("TerminalApprovalPage", () => {
  it("names the terminal when its preview answers", async () => {
    const { view } = renderPage();
    await ready(view);

    await waitFor(() =>
      expect(element(view, ".terminal-approval__title").textContent).toBe(
        'Terminal "pluto · pts-2" wants to sign in as Ada (Owner)',
      ),
    );
    expect(space.frames).toContainEqual({
      name: "device_preview",
      args: { code: "ABCD-2345" },
    });
    expect(space.asked.filter((name) => name === "device_preview")).toHaveLength(1);
  });

  it("ignores an older code's preview that answers after the newer one", async () => {
    const { commands, pending } = controlledPreviews();
    const { view } = renderPage("ABCD-2345", commands);
    await waitFor(() => expect(pending.has("ABCD-2345")).toBe(true));

    space.refuse.device_approve = new ProtocolError(
      "invalid_argument",
      "the device code is not usable",
    );
    await ready(view);
    flush(() => fireEvent.click(button(view, "Allow")));
    await waitFor(() =>
      expect(element(view, ".terminal-approval__title").textContent).toBe(
        "That code isn't valid or has expired",
      ),
    );
    // A refused code keeps one clear action: the ink button, never bare text.
    expect(button(view, "Try another code").classList.contains("btn--primary")).toBe(true);
    flush(() => fireEvent.click(button(view, "Try another code")));
    const input = element<HTMLInputElement>(view, 'input[name="device_code"]');
    flush(() => fireEvent.input(input, { target: { value: "efgh-jklm" } }));
    const form = input.closest("form");
    if (!form) throw new Error("no terminal sign-in form");
    flush(() => fireEvent.submit(form));
    await waitFor(() => expect(pending.has("EFGH-JKLM")).toBe(true));

    const newer = pending.get("EFGH-JKLM");
    if (!newer) throw new Error("no newer preview request");
    newer.resolve({ client: "new · tty1", expires_in: 900 });
    await waitFor(() =>
      expect(element(view, ".terminal-approval__title").textContent).toBe(
        'Terminal "new · tty1" wants to sign in as Ada (Owner)',
      ),
    );

    const older = pending.get("ABCD-2345");
    if (!older) throw new Error("no older preview request");
    older.resolve({ client: "old · pts-2", expires_in: 900 });
    await drain();
    expect(element(view, ".terminal-approval__title").textContent).toBe(
      'Terminal "new · tty1" wants to sign in as Ada (Owner)',
    );
  });

  it("does not consume a preview that answers after unmount", async () => {
    const { commands, pending } = controlledPreviews();
    const { view } = renderPage("ABCD-2345", commands);
    await waitFor(() => expect(pending.has("ABCD-2345")).toBe(true));
    const client = vi.fn(() => "late · tty1");

    view.unmount();
    const preview = pending.get("ABCD-2345");
    if (!preview) throw new Error("no preview request");
    preview.resolve({
      get client() {
        return client();
      },
      expires_in: 900,
    });
    await drain();
    expect(client).not.toHaveBeenCalled();
  });

  it("keeps the generic heading and Allow when the preview refuses", async () => {
    space.refuse.device_preview = new ProtocolError("unavailable", "the preview could not be read");
    const { view } = renderPage();
    const allow = await ready(view);
    await waitFor(() => expect(space.asked).toContain("device_preview"));

    expect(element(view, ".terminal-approval__title").textContent).toBe(
      "A terminal wants to sign in as Ada (Owner)",
    );
    flush(() => fireEvent.click(allow));
    await waitFor(() =>
      expect(element(view, ".terminal-approval__title").textContent).toBe("Terminal signed in"),
    );
    expect(space.deviceApprovals).toEqual(["ABCD-2345"]);
    expect(space.asked.filter((name) => name === "device_preview")).toHaveLength(1);
  });

  it("clears the terminal name while a new code's preview is pending", async () => {
    space.refuse.device_approve = new ProtocolError(
      "invalid_argument",
      "the device code is not usable",
    );
    const { view } = renderPage();
    await waitFor(() =>
      expect(element(view, ".terminal-approval__title").textContent).toBe(
        'Terminal "pluto · pts-2" wants to sign in as Ada (Owner)',
      ),
    );
    flush(() => fireEvent.click(button(view, "Allow")));
    await waitFor(() =>
      expect(element(view, ".terminal-approval__title").textContent).toBe(
        "That code isn't valid or has expired",
      ),
    );
    flush(() => fireEvent.click(button(view, "Try another code")));

    space.refuse.device_approve = undefined;
    space.deviceClient = "other · tty1";
    const release = space.holdCommand("device_preview");
    try {
      const input = element<HTMLInputElement>(view, 'input[name="device_code"]');
      flush(() => fireEvent.input(input, { target: { value: "efgh-jklm" } }));
      const form = input.closest("form");
      if (!form) throw new Error("no terminal sign-in form");
      flush(() => fireEvent.submit(form));
      await waitFor(() => expect(space.holds.device_preview).toHaveLength(0));
      expect(element(view, ".terminal-approval__title").textContent).toBe(
        "A terminal wants to sign in as Ada (Owner)",
      );
    } finally {
      release();
    }

    await waitFor(() =>
      expect(element(view, ".terminal-approval__title").textContent).toBe(
        'Terminal "other · tty1" wants to sign in as Ada (Owner)',
      ),
    );
    expect(space.frames.filter((frame) => frame.name === "device_preview")).toEqual([
      { name: "device_preview", args: { code: "ABCD-2345" } },
      { name: "device_preview", args: { code: "EFGH-JKLM" } },
    ]);
  });

  it("allows on one press, announces approval, and opens Sessions", async () => {
    const { view, onOpenSessions } = renderPage();
    const allow = await ready(view);

    expect(element(view, ".terminal-approval__code").textContent).toBe("ABCD-2345");
    // The destructive Allow is not focused for the User: the ready heading
    // holds focus, so a stray Enter cannot approve the sign-in.
    await waitFor(() => expect(document.activeElement).toBe(element(view, "[tabindex='-1']")));
    expect(document.activeElement).not.toBe(allow);
    expect(location.pathname).toBe("/device");
    expect(location.search).toBe("?code=ABCD-2345");

    flush(() => fireEvent.click(allow));
    await waitFor(() =>
      expect(element(view, ".terminal-approval__title").textContent).toBe("Terminal signed in"),
    );
    expect(space.asked.filter((name) => name === "device_approve")).toHaveLength(1);
    expect(space.deviceApprovals).toEqual(["ABCD-2345"]);
    expect(location.pathname).toBe("/device");
    expect(location.search).toBe("");

    flush(() => fireEvent.click(button(view, "Manage in Sessions")));
    expect(onOpenSessions).toHaveBeenCalledTimes(1);
  });

  it("disables both actions and marks the region busy while allowing", async () => {
    const release = space.holdCommand("device_approve");
    const { view } = renderPage();
    const allow = await ready(view);
    flush(() => fireEvent.click(allow));

    expect(element(view, ".terminal-approval").getAttribute("aria-busy")).toBe("true");
    expect(button(view, "Allowing…").disabled).toBe(true);
    expect(button(view, "Decline").disabled).toBe(true);
    expect(space.deviceApprovals).toEqual([]);

    release();
    await waitFor(() =>
      expect(element(view, ".terminal-approval__title").textContent).toBe("Terminal signed in"),
    );
    expect(space.deviceApprovals).toEqual(["ABCD-2345"]);
  });

  it("enters ready from a typed code and normalizes its case and spaces", async () => {
    history.replaceState({}, "", "/device");
    const { view } = renderPage(null);
    const input = element<HTMLInputElement>(view, 'input[name="device_code"]');
    expect(input.maxLength).toBe(16);
    flush(() => fireEvent.input(input, { target: { value: " ab cd-2345 " } }));
    expect(input.value).toBe("ABCD-2345");
    await waitFor(() => expect(button(view, "Continue").disabled).toBe(false));
    expect(space.asked).not.toContain("device_preview");
    const form = input.closest("form");
    if (!form) throw new Error("no terminal sign-in form");
    flush(() => fireEvent.submit(form));

    await ready(view);
    expect(element(view, ".terminal-approval__code").textContent).toBe("ABCD-2345");
    expect(location.pathname).toBe("/device");
    expect(location.search).toBe("?code=ABCD-2345");
  });

  it("shows invalid for a certain refusal and returns to entry", async () => {
    space.refuse.device_approve = new ProtocolError(
      "invalid_argument",
      "the device code is not usable",
    );
    const { view } = renderPage();
    const allow = await ready(view);
    flush(() => fireEvent.click(allow));

    await waitFor(() =>
      expect(element(view, ".terminal-approval__title").textContent).toBe(
        "That code isn't valid or has expired",
      ),
    );
    expect(location.pathname).toBe("/device");
    expect(location.search).toBe("");
    expect(view.container.querySelector('[role="alert"]')).toBeNull();

    flush(() => fireEvent.click(button(view, "Try another code")));
    expect(element(view, ".terminal-approval__title").textContent).toBe(
      "Enter the code from your terminal",
    );
    expect(element<HTMLInputElement>(view, 'input[name="device_code"]').value).toBe("");
  });

  it("keeps an uncertain transport failure in ready for a retry", async () => {
    space.refuse.device_approve = new ProtocolError("network", "connection lost", false);
    const { view } = renderPage();
    const allow = await ready(view);
    flush(() => fireEvent.click(allow));

    await waitFor(() => expect(view.container.querySelector('[role="alert"]')).toBeTruthy());
    expect(button(view, "Allow").disabled).toBe(false);
    expect(element(view, ".terminal-approval__code").textContent).toBe("ABCD-2345");
    expect(location.search).toBe("?code=ABCD-2345");
  });

  it("repeats a lost attempt's command id so a committed approval still answers", async () => {
    const inner = new FakeCommands() as unknown as Commands;
    const ids: (string | undefined)[] = [];
    const commands = {
      command: (name: never, args: never, timeoutMs?: number, commandId?: string) => {
        if (name === "device_approve") ids.push(commandId);
        return inner.command(name, args, timeoutMs);
      },
    } as unknown as Commands;
    space.refuse.device_approve = new ProtocolError("network", "connection lost", false);
    const view = render(() => (
      <TerminalApprovalPage
        commands={commands}
        account={account}
        code="ABCD-2345"
        onLeave={vi.fn()}
        onOpenSessions={vi.fn()}
      />
    ));

    const allow = await ready(view);
    flush(() => fireEvent.click(allow));
    await waitFor(() => expect(view.container.querySelector('[role="alert"]')).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Allow")));

    await waitFor(() => expect(ids).toHaveLength(2));
    expect(ids[0]).toBeTruthy();
    expect(ids[1]).toBe(ids[0]);
  });

  it("offers another deployment read instead of an Allow it cannot honour", async () => {
    space.refuse.space_settings = new ProtocolError("unavailable", "the Space is busy");
    const { view } = renderPage();

    await waitFor(() =>
      expect(view.container.querySelector(".terminal-approval__unknown")).toBeTruthy(),
    );
    expect(view.container.querySelector(".terminal-approval__actions")).toBeNull();
    expect(view.container.querySelector(".terminal-approval__unknown")?.textContent).toContain(
      "could not be read",
    );

    space.refuse.space_settings = undefined;
    flush(() => fireEvent.click(button(view, "Try again")));
    await ready(view);
    expect(view.container.querySelector(".terminal-approval__unknown")).toBeNull();
  });

  it("declines once, shows the result, and leaves from its quiet action", async () => {
    const { view, onLeave, onOpenSessions } = renderPage();
    await ready(view);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Decline" })));

    await waitFor(() =>
      expect(element(view, ".terminal-approval__title").textContent).toBe(
        "Canceled. The terminal will not sign in",
      ),
    );
    expect(space.asked.filter((name) => name === "device_deny")).toHaveLength(1);
    expect(space.deviceDenials).toEqual(["ABCD-2345"]);
    expect(space.deviceApprovals).toEqual([]);
    expect(location.pathname).toBe("/device");
    expect(location.search).toBe("");
    expect(element(view, ".terminal-approval__sub").textContent).toBe(
      "The terminal has been told.",
    );
    // One action answers the decline; the only other control is the head's
    // language switch.
    expect(view.container.querySelectorAll(".terminal-approval__column button")).toHaveLength(1);
    expect(onLeave).not.toHaveBeenCalled();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Back to Neha" })));
    expect(onLeave).toHaveBeenCalledTimes(1);
    expect(onOpenSessions).not.toHaveBeenCalled();
  });

  it("does not decline on Escape", async () => {
    const { view, onLeave } = renderPage();
    const allow = await ready(view);
    flush(() => fireEvent.keyDown(allow, { key: "Escape" }));

    await drain();
    // A single stray Escape must never answer for the User: the page stays
    // ready, sends nothing, and leaves no silent decline behind.
    expect(space.asked.filter((name) => name === "device_deny")).toHaveLength(0);
    expect(space.deviceDenials).toEqual([]);
    expect(space.deviceApprovals).toEqual([]);
    expect(onLeave).not.toHaveBeenCalled();
    expect(element(view, ".terminal-approval__title").textContent).toBe(
      'Terminal "pluto · pts-2" wants to sign in as Ada (Owner)',
    );
    expect(button(view, "Allow").disabled).toBe(false);
  });

  it("leaves without an error when the code cannot be declined", async () => {
    space.refuse.device_deny = new ProtocolError(
      "invalid_argument",
      "the device code is not usable",
    );
    const { view, onLeave } = renderPage();
    await ready(view);
    flush(() => fireEvent.click(button(view, "Decline")));

    await waitFor(() => expect(onLeave).toHaveBeenCalledTimes(1));
    expect(view.container.querySelector('[role="alert"]')).toBeNull();
    expect(view.container.textContent).not.toContain("Canceled. The terminal will not sign in");
    expect(space.deviceDenials).toEqual([]);
  });

  it("keeps a failed decline ready and repeats its command id", async () => {
    const inner = new FakeCommands() as unknown as Commands;
    const ids: (string | undefined)[] = [];
    const commands = {
      command: (name: never, args: never, timeoutMs?: number, commandId?: string) => {
        if (name === "device_deny") ids.push(commandId);
        return inner.command(name, args, timeoutMs);
      },
    } as unknown as Commands;
    space.refuse.device_deny = new ProtocolError("network", "connection lost", false);
    const { view, onLeave } = renderPage("ABCD-2345", commands);
    await ready(view);
    flush(() => fireEvent.click(button(view, "Decline")));

    await waitFor(() => expect(view.container.querySelector('[role="alert"]')).toBeTruthy());
    expect(button(view, "Allow").disabled).toBe(false);
    expect(button(view, "Decline").disabled).toBe(false);
    expect(element(view, ".terminal-approval__code").textContent).toBe("ABCD-2345");
    expect(location.search).toBe("?code=ABCD-2345");
    expect(onLeave).not.toHaveBeenCalled();

    space.refuse.device_deny = undefined;
    flush(() => fireEvent.click(button(view, "Decline")));
    await waitFor(() => expect(ids).toHaveLength(2));
    expect(ids[0]).toBeTruthy();
    expect(ids[1]).toBe(ids[0]);
    await waitFor(() =>
      expect(element(view, ".terminal-approval__title").textContent).toBe(
        "Canceled. The terminal will not sign in",
      ),
    );
    expect(space.deviceDenials).toEqual(["ABCD-2345"]);
  });

  it("disables both actions and marks the region busy while declining", async () => {
    const release = space.holdCommand("device_deny");
    const { view } = renderPage();
    await ready(view);
    try {
      flush(() => fireEvent.click(button(view, "Decline")));

      expect(element(view, ".terminal-approval").getAttribute("aria-busy")).toBe("true");
      expect(view.queryByRole("button", { name: "Allowing…" })).toBeNull();
      expect(button(view, "Declining…").disabled).toBe(true);
      expect(button(view, "Allow").disabled).toBe(true);
      expect(space.deviceDenials).toEqual([]);
    } finally {
      release();
    }

    await waitFor(() =>
      expect(element(view, ".terminal-approval__title").textContent).toBe(
        "Canceled. The terminal will not sign in",
      ),
    );
    expect(space.deviceDenials).toEqual(["ABCD-2345"]);
  });

  it("shows the unavailable state on a hosted Space", async () => {
    space.hosted = true;
    const { view } = renderPage();

    await waitFor(() =>
      expect(element(view, ".terminal-approval__title").textContent).toBe(
        "Terminal sign-in isn't available on this Space",
      ),
    );
    expect(view.container.textContent).toContain(
      "On a hosted Space, run neha login --email on the terminal instead.",
    );
    expect(view.queryByRole("button", { name: "Allow" })).toBeNull();
    // A hosted Space keeps one way home: the page links back to it rather than
    // stranding the reader on a state they cannot act on.
    const home = view.getByRole("link", { name: "Back to Neha" });
    expect(home.getAttribute("href")).toBe("/");
  });

  it("keeps the standalone head on one line with the language switch", () => {
    const { view } = renderPage();
    const head = view.container.querySelector(".terminal-approval__head");
    expect(head?.querySelector(".brand__word")?.textContent).toBe("Neha");
    expect(head?.querySelector(".locale-switch")).toBeTruthy();
    expect([...(head?.children ?? [])]).toHaveLength(2);
    const rule = findRules(".terminal-approval__head", {
      path: "pages/device/ui/TerminalApprovalPage.css",
    })[0];
    if (!rule) throw new Error("no .terminal-approval__head rule");
    expect(declValue(rule, "flex-wrap")).toBe("nowrap");
  });
});
