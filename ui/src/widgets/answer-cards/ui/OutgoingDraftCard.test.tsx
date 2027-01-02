import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush as solidFlush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { Approval, OutgoingDraft, OutgoingDraftValues } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { outgoingDraftCopyText, validateOutgoingDraft } from "@/shared/lib/chat";
import ApprovalCard from "./ApprovalCard";
import OutgoingDraftCard from "./OutgoingDraftCard";

function draft(overrides: Partial<OutgoingDraft> = {}): OutgoingDraft {
  return {
    source: "email",
    kind: "email",
    values: {
      to: "ada@example.com",
      subject: "Weekly update",
      body: "Hello from Neha.",
    },
    binding: {
      flags: { to: "--to", subject: "--subject", body: "--body" },
    },
    ...overrides,
  };
}

function approval(overrides: Partial<Approval> = {}): Approval {
  return {
    approval: "a1",
    run: "r1",
    bot: "b1",
    chat: "h1",
    action: "act1",
    step: 1,
    tool: "run_skill_script",
    summary: "run_skill_script: email/mail-send.sh",
    reason: "rule",
    rule: null,
    outgoing_draft: draft(),
    ...overrides,
  };
}

function setClipboard(writeText: ReturnType<typeof vi.fn>) {
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
}

function field(container: HTMLElement, name: string): HTMLInputElement | HTMLTextAreaElement {
  const found = container.querySelector<HTMLInputElement | HTMLTextAreaElement>(`[name="${name}"]`);
  if (!found) throw new Error(`no ${name} field`);
  return found;
}

function buttonLabel(known: HTMLButtonElement): string {
  return known.textContent?.trim() || known.getAttribute("aria-label") || "";
}

function button(container: HTMLElement, text: string): HTMLButtonElement {
  const found = [...container.querySelectorAll<HTMLButtonElement>("button")].find(
    (known) => buttonLabel(known) === text,
  );
  if (!found) throw new Error(`no ${text} button`);
  return found;
}

function liveDraft(source = draft()) {
  const onSent = vi.fn<(values: OutgoingDraftValues) => void>();
  const onDeclined = vi.fn();
  const view = render(() => {
    const [decided, setDecided] = createSignal<boolean | null>(null);
    const [values, setValues] = createSignal<OutgoingDraftValues | null>(null);
    return (
      <OutgoingDraftCard
        draft={source}
        decided={decided()}
        decidedValues={values()}
        botName="Scout"
        onSend={(sent) => {
          onSent(sent);
          setValues(sent);
          setDecided(true);
        }}
        onDecline={() => {
          onDeclined();
          setDecided(false);
        }}
      />
    );
  });
  return { ...view, onSent, onDeclined };
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  Reflect.deleteProperty(navigator, "clipboard");
  solidFlush(() => setLocale("en-US"));
});

describe("OutgoingDraftCard", () => {
  it("edits recipient, subject, and body, omits a blank subject, and sends the edited values", () => {
    const view = liveDraft();

    expect(view.container.querySelector("h2")?.textContent).toBe("Email draft");
    const to = field(view.container, "outgoing_draft_to");
    const subject = field(view.container, "outgoing_draft_subject");
    const body = field(view.container, "outgoing_draft_body");
    expect(to.value).toBe("ada@example.com");
    expect(to.readOnly).toBe(false);
    expect(subject.value).toBe("Weekly update");
    expect(body.value).toBe("Hello from Neha.");

    solidFlush(() => {
      fireEvent.input(to, { target: { value: "bob@example.com" } });
      fireEvent.input(subject, { target: { value: "  " } });
      fireEvent.input(body, { target: { value: "Updated body." } });
    });
    solidFlush(() => fireEvent.click(button(view.container, "Send")));

    expect(view.onSent).toHaveBeenCalledWith({
      to: "bob@example.com",
      body: "Updated body.",
    });
    // The card freezes on the final sent values and offers no further edits.
    expect(view.container.querySelector(".approval__outcome")?.textContent).toBe(
      "Approved to send",
    );
    expect(field(view.container, "outgoing_draft_to").value).toBe("bob@example.com");
    expect(field(view.container, "outgoing_draft_subject").value).toBe("");
    expect(field(view.container, "outgoing_draft_body").value).toBe("Updated body.");
    expect(field(view.container, "outgoing_draft_to").readOnly).toBe(true);
    expect([...view.container.querySelectorAll("button")].map(buttonLabel)).toEqual(["Copy"]);
  });

  it("uses Publish for a post draft", () => {
    const view = render(() => (
      <OutgoingDraftCard
        draft={draft({
          source: "community",
          kind: "post",
          values: { to: "general", body: "Release notes." },
        })}
        onSend={() => undefined}
        onDecline={() => undefined}
      />
    ));
    expect(button(view.container, "Publish")).toBeTruthy();
    expect(view.container.querySelector("button")?.textContent).toContain("Publish");
    expect(field(view.container, "outgoing_draft_to").placeholder).toBe("Recipient or target");
  });

  it("publishes a post draft without a recipient binding", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    setClipboard(writeText);
    const view = liveDraft(
      draft({
        source: "x",
        kind: "post",
        values: { to: "", body: "Original post." },
        binding: { keys: { body: "text" } },
      }),
    );
    expect(view.container.querySelector('[name="outgoing_draft_to"]')).toBeNull();
    expect(view.container.querySelector('[name="outgoing_draft_subject"]')).toBeNull();
    expect(view.container.textContent).not.toContain("Recipient");
    const body = field(view.container, "outgoing_draft_body");
    expect(body.value).toBe("Original post.");
    expect(button(view.container, "Publish").disabled).toBe(false);

    solidFlush(() => fireEvent.input(body, { target: { value: " " } }));
    expect(button(view.container, "Publish").disabled).toBe(true);
    expect(view.container.textContent).toContain("Enter a body.");

    solidFlush(() => fireEvent.input(body, { target: { value: "Edited post." } }));
    solidFlush(() => fireEvent.click(button(view.container, "Publish")));
    expect(view.onSent).toHaveBeenCalledWith({ to: "", body: "Edited post." });
    expect(view.container.querySelector('[name="outgoing_draft_to"]')).toBeNull();

    fireEvent.click(button(view.container, "Copy"));
    await waitFor(() => expect(button(view.container, "Copied")).toBeTruthy());
    expect(writeText).toHaveBeenCalledWith("Edited post.");
  });

  it("edits and copies a post draft that maps a subject without a recipient", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    setClipboard(writeText);
    const view = liveDraft(
      draft({
        source: "x",
        kind: "post",
        values: { to: "", subject: "Launch", body: "Original post." },
        binding: { keys: { subject: "title", body: "text" } },
      }),
    );
    expect(view.container.querySelector('[name="outgoing_draft_to"]')).toBeNull();
    const subject = field(view.container, "outgoing_draft_subject");
    expect(subject.value).toBe("Launch");
    expect(field(view.container, "outgoing_draft_body").value).toBe("Original post.");

    solidFlush(() => fireEvent.input(subject, { target: { value: "Edited title" } }));
    solidFlush(() =>
      fireEvent.input(field(view.container, "outgoing_draft_body"), {
        target: { value: "Edited post." },
      }),
    );
    solidFlush(() => fireEvent.click(button(view.container, "Publish")));
    expect(view.onSent).toHaveBeenCalledWith({
      to: "",
      subject: "Edited title",
      body: "Edited post.",
    });
    expect(outgoingDraftCopyText({ to: "", subject: "Edited title", body: "Edited post." })).toBe(
      "Subject: Edited title\n\nEdited post.",
    );
    fireEvent.click(button(view.container, "Copy"));
    await waitFor(() => expect(button(view.container, "Copied")).toBeTruthy());
    expect(writeText).toHaveBeenCalledWith("Subject: Edited title\n\nEdited post.");
  });

  it("still requires a recipient for a mapped post, an email, and a message", () => {
    for (const source of [
      draft({
        source: "community",
        kind: "post",
        values: { to: "general", body: "Release notes." },
      }),
      draft(),
      draft({
        source: "chat",
        kind: "message",
        values: { to: "general", body: "Original message." },
        binding: { flags: { to: "--to", body: "--body" } },
      }),
    ]) {
      const view = render(() => (
        <OutgoingDraftCard draft={source} onSend={() => undefined} onDecline={() => undefined} />
      ));
      const to = field(view.container, "outgoing_draft_to");
      expect(to.value).not.toBe("");
      solidFlush(() => fireEvent.input(to, { target: { value: "" } }));
      expect(button(view.container, source.kind === "post" ? "Publish" : "Send").disabled).toBe(
        true,
      );
      expect(view.container.textContent).toContain("Enter a recipient.");
      view.unmount();
    }
  });

  it("only edits and validates the fields its binding maps", () => {
    const view = liveDraft(
      draft({
        source: "chat",
        kind: "message",
        values: { to: "general", body: "Original message." },
        binding: { flags: { to: "--to", body: "--body" } },
      }),
    );
    expect(view.container.querySelector('input[name="outgoing_draft_subject"]')).toBeNull();
    solidFlush(() =>
      fireEvent.input(field(view.container, "outgoing_draft_body"), {
        target: { value: "Edited message." },
      }),
    );
    solidFlush(() => fireEvent.click(button(view.container, "Send")));
    expect(view.onSent).toHaveBeenCalledWith({
      to: "general",
      body: "Edited message.",
    });
  });

  it("disables sending while invalid and explains each fix", () => {
    const view = liveDraft();
    const send = button(view.container, "Send");
    expect(send.disabled).toBe(false);

    const to = field(view.container, "outgoing_draft_to");
    solidFlush(() => fireEvent.input(to, { target: { value: "not-an-address" } }));
    expect(button(view.container, "Send").disabled).toBe(true);
    expect(view.container.textContent).toContain(
      "Enter a valid email address, separated by commas.",
    );

    solidFlush(() => fireEvent.input(to, { target: { value: "" } }));
    expect(view.container.textContent).toContain("Enter a recipient.");

    solidFlush(() => {
      fireEvent.input(to, { target: { value: "ada@example.com" } });
      fireEvent.input(field(view.container, "outgoing_draft_subject"), { target: { value: "" } });
      fireEvent.input(field(view.container, "outgoing_draft_body"), { target: { value: " " } });
    });
    expect(button(view.container, "Send").disabled).toBe(true);
    expect(view.container.textContent).toContain("Enter a subject or a body.");
    expect(view.onSent).not.toHaveBeenCalled();
  });

  it("enforces the same limits as the Space", () => {
    expect(validateOutgoingDraft({ to: "a@b.com", body: "x" }, "email").valid).toBe(true);
    expect(validateOutgoingDraft({ to: "not-an-email", body: "x" }, "email").to).toBe(
      "to_invalid_email",
    );
    expect(
      validateOutgoingDraft({ to: "a@b.com", subject: "line\nbreak", body: "x" }, "email").subject,
    ).toBe("subject_single_line");
    expect(validateOutgoingDraft({ to: "a@b.com", body: "x".repeat(16_001) }, "email").body).toBe(
      "body_too_long",
    );
    expect(validateOutgoingDraft({ to: "general", body: "" }, "post").body).toBe("body_required");
    expect(validateOutgoingDraft({ to: "general", body: "ok" }, "post").valid).toBe(true);
    expect(validateOutgoingDraft({ to: "bad\nline", body: "ok" }, "message").to).toBe(
      "to_single_line",
    );
    expect(validateOutgoingDraft({ to: "general", body: "ok" }, "message").valid).toBe(true);
    expect(validateOutgoingDraft({ to: "", body: "ok" }, "post").to).toBe("to_required");
    expect(validateOutgoingDraft({ to: "", body: "ok" }, "post", { requireTo: true }).to).toBe(
      "to_required",
    );
    expect(validateOutgoingDraft({ to: "", body: "ok" }, "post", { requireTo: false }).valid).toBe(
      true,
    );
    expect(validateOutgoingDraft({ to: "", body: " " }, "post", { requireTo: false }).body).toBe(
      "body_required",
    );
    expect(validateOutgoingDraft({ to: "", body: "ok" }, "email", { requireTo: false }).to).toBe(
      "to_required",
    );
    expect(validateOutgoingDraft({ to: "", body: "ok" }, "message", { requireTo: false }).to).toBe(
      "to_required",
    );
    expect(
      validateOutgoingDraft({ to: "x".repeat(255), body: "ok" }, "post", { requireTo: false }).to,
    ).toBe("to_too_long");
    expect(
      validateOutgoingDraft({ to: "two\nlines", body: "ok" }, "post", { requireTo: false }).to,
    ).toBe("to_single_line");
    expect(validateOutgoingDraft({ to: "\n", body: "ok" }, "post", { requireTo: false }).to).toBe(
      "to_single_line",
    );
    expect(
      validateOutgoingDraft({ to: " ".repeat(255), body: "ok" }, "post", { requireTo: false }).to,
    ).toBe("to_too_long");
  });

  it("copies the draft text through the shared clipboard feedback", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    setClipboard(writeText);
    const view = liveDraft();

    fireEvent.click(button(view.container, "Copy"));
    await waitFor(() => expect(button(view.container, "Copied")).toBeTruthy());
    expect(writeText).toHaveBeenCalledWith(
      "Recipient: ada@example.com\nSubject: Weekly update\n\nHello from Neha.",
    );
  });

  it("freezes on the recorded final values after another client's decision", () => {
    const view = render(() => (
      <OutgoingDraftCard
        draft={draft()}
        decided
        decidedValues={{ to: "final@example.com", subject: "Final", body: "Final body." }}
        onSend={() => undefined}
      />
    ));
    expect(view.container.querySelector(".approval__outcome")?.textContent).toBe(
      "Approved to send",
    );
    expect(field(view.container, "outgoing_draft_to").value).toBe("final@example.com");
    expect(field(view.container, "outgoing_draft_subject").value).toBe("Final");
    expect(field(view.container, "outgoing_draft_body").value).toBe("Final body.");
    expect(field(view.container, "outgoing_draft_body").readOnly).toBe(true);
    expect(view.container.textContent).not.toContain("Discard");
  });

  it("marks a declined draft discarded and keeps it readable", () => {
    const view = liveDraft();
    solidFlush(() => fireEvent.click(button(view.container, "Discard")));
    expect(view.onDeclined).toHaveBeenCalledTimes(1);
    expect(view.container.querySelector(".approval__outcome")?.textContent).toBe("Discarded");
    expect(field(view.container, "outgoing_draft_to").value).toBe("ada@example.com");
    expect(field(view.container, "outgoing_draft_to").readOnly).toBe(true);
    expect(button(view.container, "Copy")).toBeTruthy();
  });

  it("shows an expired draft read-only without sending", () => {
    const view = render(() => (
      <OutgoingDraftCard draft={draft()} expired onSend={() => undefined} />
    ));
    expect(view.container.querySelector(".approval__outcome")?.textContent).toBe("Expired");
    expect(view.container.textContent).toContain("This draft expired without sending.");
    expect(field(view.container, "outgoing_draft_body").value).toBe("Hello from Neha.");
    expect(field(view.container, "outgoing_draft_body").readOnly).toBe(true);
    expect([...view.container.querySelectorAll("button")].map(buttonLabel)).toEqual(["Copy"]);
  });

  it("renders a read-only preview with only Copy for a non-answerer", () => {
    const view = render(() => (
      <OutgoingDraftCard
        embedded
        draft={draft()}
        canAnswer={false}
        waitingName="Ada"
        onSend={() => undefined}
      />
    ));
    expect(view.container.textContent).toContain("Waiting for Ada");
    expect(field(view.container, "outgoing_draft_to").readOnly).toBe(true);
    expect([...view.container.querySelectorAll("button")].map(buttonLabel)).toEqual(["Copy"]);
  });

  it("uses the Chinese labels and draft headline", async () => {
    solidFlush(() => setLocale("zh-CN"));
    const view = render(() => (
      <OutgoingDraftCard draft={draft()} onSend={() => undefined} onDecline={() => undefined} />
    ));
    await waitFor(() => expect(view.container.querySelector("h2")?.textContent).toBe("邮箱 草稿"));
    expect(view.container.textContent).toContain("收件人");
    expect(view.container.textContent).toContain("主题");
    expect(view.container.textContent).toContain("正文");
    expect(button(view.container, "发送")).toBeTruthy();
    expect(button(view.container, "放弃")).toBeTruthy();
    expect(button(view.container, "复制")).toBeTruthy();
  });

  it("loads a new card's values when a reused timeline slot switches drafts", () => {
    const view = render(() => {
      const [cardKey, setCardKey] = createSignal("a1");
      const [current, setCurrent] = createSignal(draft());
      return (
        <>
          <OutgoingDraftCard draft={current()} cardKey={cardKey()} onSend={() => undefined} />
          <button
            type="button"
            data-switch
            onClick={() => {
              setCurrent(
                draft({
                  source: "community",
                  kind: "post",
                  values: { to: "general", body: "Next post." },
                }),
              );
              setCardKey("a2");
            }}
          >
            Switch
          </button>
        </>
      );
    });
    solidFlush(() =>
      fireEvent.input(field(view.container, "outgoing_draft_body"), {
        target: { value: "Unsaved edit." },
      }),
    );
    solidFlush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>("[data-switch]")!),
    );
    expect(view.container.querySelector("h2")?.textContent).toBe("community draft");
    expect(field(view.container, "outgoing_draft_to").value).toBe("general");
    expect(field(view.container, "outgoing_draft_body").value).toBe("Next post.");
    expect(button(view.container, "Publish")).toBeTruthy();
  });

  it("renders a source Thread row in its own header only when provided", () => {
    const onOpen = vi.fn();
    const view = render(() => (
      <OutgoingDraftCard
        draft={draft()}
        botName="Scout"
        threadSource={{ title: "Launch notes", onOpen }}
      />
    ));
    const link = view.getByRole("button", { name: "Open source Thread: Launch notes" });
    expect(link.textContent).toBe("From Thread: Launch notes");
    expect(link.closest("header")?.querySelector("h2")?.textContent).toBe("Email draft");
    solidFlush(() => fireEvent.click(link));
    expect(onOpen).toHaveBeenCalledTimes(1);
    view.unmount();

    const plain = render(() => <OutgoingDraftCard draft={draft()} botName="Scout" />);
    expect(plain.queryByRole("button", { name: /^Open source Thread:/ })).toBeNull();
  });
});

describe("ApprovalCard outgoing draft integration", () => {
  it("renders the source Thread row in the draft header", () => {
    const onOpen = vi.fn();
    const view = render(() => (
      <ApprovalCard
        approval={approval()}
        botName="Scout"
        pending={false}
        onDecide={() => undefined}
        threadSource={{ title: "Launch notes", onOpen }}
      />
    ));
    const link = view.getByRole("button", { name: "Open source Thread: Launch notes" });
    expect(link.textContent).toBe("From Thread: Launch notes");
    expect(link.closest("header")?.querySelector("h2")?.textContent).toBe("Email draft");
    solidFlush(() => fireEvent.click(link));
    expect(onOpen).toHaveBeenCalledTimes(1);
  });

  it("routes an outgoing draft approval to the editable draft card without Always allow", () => {
    const onDecide = vi.fn();
    const view = render(() => (
      <ApprovalCard
        approval={approval({
          lasting_scope: { server: { server: "s1" } },
          lasting_scope_display: { server: { server: "s1" } },
        })}
        botName="Scout"
        pending={false}
        canLasting
        onDecide={onDecide}
      />
    ));
    expect(view.container.querySelector(".approval--draft")).toBeTruthy();
    expect(view.container.querySelector("h2")?.textContent).toBe("Email draft");
    expect(view.container.querySelector(".approval__scope")).toBeNull();
    expect(view.container.textContent).not.toContain("Always allow");
    expect([...view.container.querySelectorAll("button")].map(buttonLabel)).toEqual([
      "Send",
      "Discard",
      "Copy",
    ]);
    solidFlush(() => fireEvent.click(button(view.container, "Send")));
    expect(onDecide).toHaveBeenCalledWith(
      expect.objectContaining({ approval: "a1" }),
      true,
      false,
      { to: "ada@example.com", subject: "Weekly update", body: "Hello from Neha." },
    );
  });

  it("keeps the draft read-only on an older Space and sends the original without edits", () => {
    const onDecide = vi.fn();
    const view = render(() => (
      <ApprovalCard
        approval={approval()}
        botName="Scout"
        pending={false}
        draftEditable={false}
        onDecide={onDecide}
      />
    ));
    expect(view.container.textContent).toContain(
      "This Space is older and can only send the draft as written.",
    );
    expect(field(view.container, "outgoing_draft_to").readOnly).toBe(true);
    expect(button(view.container, "Discard")).toBeTruthy();
    solidFlush(() => fireEvent.click(button(view.container, "Send")));
    expect(onDecide).toHaveBeenCalledWith(
      expect.objectContaining({ approval: "a1" }),
      true,
      false,
      undefined,
    );
  });

  it("keeps existing approval cards untouched", () => {
    const view = render(() => (
      <ApprovalCard
        approval={{
          approval: "a2",
          run: "r2",
          bot: "b1",
          chat: "h1",
          action: "act2",
          step: 1,
          tool: "write_file",
          summary: "write_file: notes.txt",
          reason: "rule",
          rule: null,
          lasting_scope: null,
        }}
        botName="Scout"
        pending={false}
        onDecide={() => undefined}
      />
    ));
    expect(view.container.querySelector(".approval--draft")).toBeNull();
    expect(view.container.querySelector(".outgoing-draft")).toBeNull();
    expect(
      [...view.container.querySelectorAll(".approval__actions button")].map((b) => b.textContent),
    ).toEqual(["Allow once", "Deny"]);
  });
});
