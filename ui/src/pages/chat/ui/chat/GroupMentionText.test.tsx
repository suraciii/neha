import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it } from "vitest";
import GroupMentionText from "./GroupMentionText";
import { hasMentionToken } from "./groupMentions";

afterEach(cleanup);

const ada = { name: "Ada" };
const adaLovelace = { name: "Ada Lovelace" };

const chipTexts = (container: HTMLElement) =>
  [...container.querySelectorAll(".group-mention-chip")].map((chip) => chip.textContent);

describe("GroupMentionText", () => {
  it("chips only verified, exact, boundary-safe mentions and keeps the whole text literal", () => {
    const text = "Hi @Ada Lovelace and @Ada, not x@Ada or @Grace.\n@all";
    const view = render(() => <GroupMentionText text={text} bots={[ada, adaLovelace]} allBots />);

    expect(view.container.textContent).toBe(text);
    expect(chipTexts(view.container)).toEqual(["@Ada Lovelace", "@Ada", "@all"]);
    expect(view.container.querySelectorAll(".group-mention-chip--all")).toHaveLength(1);
  });

  it("leaves @all and unverified names literal without the wire flags", () => {
    const text = "@Ada @Grace @all";
    const view = render(() => <GroupMentionText text={text} bots={[ada]} />);

    expect(view.container.textContent).toBe(text);
    expect(chipTexts(view.container)).toEqual(["@Ada"]);
  });
});

describe("hasMentionToken", () => {
  it("recognizes a token at the mention boundaries without regard to case", () => {
    expect(hasMentionToken("ask @scout about it", "Scout")).toBe(true);
    expect(hasMentionToken("ask @Scout, please", "Scout")).toBe(true);
    expect(hasMentionToken("mail me@Scout", "Scout")).toBe(false);
    expect(hasMentionToken("ask @Scoutish", "Scout")).toBe(false);
    expect(hasMentionToken("ask@Scout", "Scout")).toBe(false);
    expect(hasMentionToken("ask @Scout", "Scout")).toBe(true);
  });
});
