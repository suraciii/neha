// Which pane owns the phone's Screen step. A Chat that is leaving keeps its
// pane mounted for a bounded handoff, and only the Chat on screen may render
// the room or write the history step.
import { render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import type { Account, Bot, Computer } from "@/shared/api";
import ChatScreen from "./ChatScreen";

const account = { id: "u1" } as Account;
const computer = { kind: "hosted", screen: true, online: true } as unknown as Computer;
const bot = { id: "b1", name: "Karl" } as unknown as Bot;

function screen(retiring: boolean) {
  return (
    <ChatScreen
      account={account}
      computer={computer}
      localComputerId={null}
      screenOpen
      bot={bot}
      onScreenToggle={() => {}}
      claim={false}
      onClaimed={() => {}}
      mobile
      conversationId="h1"
      retiring={retiring}
    />
  );
}

describe("a phone pane's Screen step", () => {
  it("stays with the Chat on screen and leaves a retiring pane alone", () => {
    history.replaceState(null, "");
    const before = history.length;
    const retiring = render(() => screen(true));
    flush();
    expect(retiring.container.querySelector(".screen")).toBeNull();
    expect(history.length).toBe(before);
    retiring.unmount();

    const active = render(() => screen(false));
    flush();
    expect(active.container.querySelector(".screen")).not.toBeNull();
    expect(history.length).toBe(before + 1);
    active.unmount();
    history.replaceState(null, "");
  });
});
