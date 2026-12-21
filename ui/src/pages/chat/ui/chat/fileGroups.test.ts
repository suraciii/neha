import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import type { FileSummary, Message } from "@/shared/api";
import {
  collapseAutoFoldGroup,
  createFoldController,
  documentRowTitle,
  documentTypeLabel,
  foldAutoExpandedGroups,
  foldGroupOpen,
  isOrdinaryDocumentMediaType,
  sharedTitle,
  stripDocumentExtension,
  toggleFoldGroup,
} from "@/shared/lib/chat";
import { segmentMessageFiles } from "@/shared/ui/MessageFiles";
import {
  type DocumentMessageInput,
  groupDocumentMessages,
  isPureDocumentMessage,
  locateDocumentRow,
  locatePageCard,
  messagePaperTarget,
  revealDocumentFile,
} from "./fileGroups";

function fileOf(id: string, name: string, mediaType: string, size = 2048): FileSummary {
  return {
    id,
    chat: "c1",
    name,
    media_type: mediaType,
    size,
    sha256: "ab".repeat(32),
    author: { kind: "bot", id: "b1" },
    at: "2026-01-01T00:00:00.000Z",
    seq: "1",
  };
}

function pdf(id: string, name: string): FileSummary {
  return fileOf(id, name, "application/pdf");
}

function messageOf(id: string, overrides: Partial<Message> = {}): Message {
  return {
    id,
    chat: "c1",
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    text: "",
    at: "2026-01-01T00:00:00.000Z",
    seq: "1",
    run: "r1",
    file: null,
    files: [],
    ...overrides,
  };
}

function records(...files: FileSummary[]): Record<string, FileSummary> {
  return Object.fromEntries(files.map((file) => [file.id, file]));
}

// Solid 2 commits reactive writes on flush; a direct controller call in a
// test reads the committed state only after the same flush an event performs.
function act<T>(action: () => T): T {
  let result!: T;
  flush(() => {
    result = action();
  });
  return result;
}

afterEach(() => {
  document.body.innerHTML = "";
});

describe("sharedTitle", () => {
  it("reads the common short prefix before the spaced middle dot", () => {
    expect(
      sharedTitle(["西湖晨读 · 学生版.pdf", "西湖晨读 · 教师版.pdf", "西湖晨读 · 练习.pdf"]),
    ).toBe("西湖晨读");
  });

  it("rejects a common word stem, different prefixes, an overlong prefix, or no second segment", () => {
    expect(sharedTitle(["西湖晨读-学生版.pdf", "西湖晨读-教师版.pdf"])).toBe("");
    expect(sharedTitle(["西湖晨读 · 学生版.pdf", "课堂记录 · 教师版.pdf"])).toBe("");
    expect(sharedTitle(["一二三四五六七八九 · 甲.pdf", "一二三四五六七八九 · 乙.pdf"])).toBe("");
    expect(sharedTitle(["西湖晨读 · 学生版.pdf", "西湖晨读.pdf"])).toBe("");
    expect(sharedTitle(["西湖晨读 · 学生版.pdf", "西湖晨读 ·  "])).toBe("");
    expect(sharedTitle(["西湖晨读 · 学生版.pdf"])).toBe("");
    expect(sharedTitle([])).toBe("");
  });

  it("lets later spaced segments remain part of the detail", () => {
    expect(sharedTitle(["西湖晨读 · 学生版 · 补充.pdf", "西湖晨读 · 教师版 · 补充.pdf"])).toBe(
      "西湖晨读",
    );
  });
});

describe("document row names", () => {
  it("strips the topic prefix and extension only for a themed row", () => {
    expect(documentRowTitle("西湖晨读 · 学生版.pdf", "西湖晨读")).toBe("学生版");
    expect(documentRowTitle("西湖晨读 · 第1周.阅读.docx", "西湖晨读")).toBe("第1周.阅读");
    expect(documentRowTitle("西湖晨读 · 课堂流程", "西湖晨读")).toBe("课堂流程");
    expect(documentRowTitle("西湖晨读 · 学生版.pdf", "")).toBe("西湖晨读 · 学生版.pdf");
    expect(documentRowTitle("other.pdf", "西湖晨读")).toBe("other.pdf");
  });

  it("keeps a dotfile or an odd suffix intact", () => {
    expect(stripDocumentExtension(".env")).toBe(".env");
    expect(stripDocumentExtension("a.archive.very-long-extension")).toBe(
      "a.archive.very-long-extension",
    );
  });

  it("names the type from the extension then the media type", () => {
    expect(documentTypeLabel(pdf("p1", "西湖晨读 · 学生版.pdf"))).toBe("PDF");
    expect(
      documentTypeLabel(
        fileOf(
          "d1",
          "西湖晨读 · 学生版.docx",
          "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ),
      ),
    ).toBe("DOCX");
    expect(documentTypeLabel(fileOf("x1", "notes.txt", "text/plain"))).toBe("TXT");
    expect(documentTypeLabel(fileOf("q1", "no-extension", "text/plain"))).toBe("TXT");
    expect(documentTypeLabel(fileOf("h1", "page.html", "text/html"))).toBe("HTML");
  });
});

describe("ordinary document classification and message segmentation", () => {
  it("keeps only inert document types as ordinary documents", () => {
    expect(isOrdinaryDocumentMediaType("application/pdf")).toBe(true);
    expect(isOrdinaryDocumentMediaType("text/plain; charset=utf-8")).toBe(true);
    expect(isOrdinaryDocumentMediaType("text/csv")).toBe(true);
    expect(isOrdinaryDocumentMediaType("text/html")).toBe(false);
    expect(isOrdinaryDocumentMediaType("image/svg+xml")).toBe(false);
    expect(isOrdinaryDocumentMediaType("application/octet-stream")).toBe(false);
  });

  it("segments consecutive images and documents, and keeps audio, unknown, missing, and failed images alone", () => {
    const files = records(
      pdf("d1", "a.pdf"),
      pdf("d2", "b.pdf"),
      fileOf("i1", "a.png", "image/png"),
      fileOf("i2", "b.png", "image/png"),
      fileOf("a1", "a.mp3", "audio/mpeg"),
      fileOf(
        "w1",
        "c.docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
      ),
      pdf("d3", "d.pdf"),
      fileOf("h1", "page.html", "text/html"),
    );
    const ids = ["d1", "d2", "i1", "i2", "a1", "w1", "d3", "h1", "missing"];
    const segments = segmentMessageFiles(ids, files, { i2: true });
    expect(
      segments.map((segment) =>
        segment.kind === "images" || segment.kind === "documents"
          ? [segment.kind, segment.entries.map((entry) => entry.id)]
          : [segment.kind, segment.entry.id],
      ),
    ).toEqual([
      ["documents", ["d1", "d2"]],
      ["images", ["i1"]],
      ["other", "i2"],
      ["audio", "a1"],
      ["documents", ["w1", "d3"]],
      ["other", "h1"],
      ["other", "missing"],
    ]);
  });
});

describe("grouping documents across Messages", () => {
  it("joins consecutive pure-document Bot Messages with the same author, acting identity, and non-empty run", () => {
    const files = records(
      pdf("f1", "西湖晨读 · 学生版.pdf"),
      pdf("f2", "西湖晨读 · 教师版.pdf"),
      pdf("f3", "西湖晨读 · 听力练习.pdf"),
      pdf("f4", "西湖晨读 · 写作自评表.pdf"),
    );
    const first = messageOf("m1", { files: ["f1", "f2"] });
    const second = messageOf("m2", { files: ["f3", "f4"] });
    const groups = groupDocumentMessages(
      [
        { message: first, fileIds: ["f1", "f2"] },
        { message: second, fileIds: ["f3", "f4"] },
      ],
      files,
      "c1",
    );
    expect(groups.groups).toHaveLength(1);
    const group = groups.groups[0]!;
    expect(group.total).toBe(4);
    expect(group.foldable).toBe(true);
    expect(group.topic).toBe("西湖晨读");
    expect(group.firstMessageId).toBe("m1");
    expect(group.fileIds).toEqual(["f1", "f2", "f3", "f4"]);
    expect(group.parts).toEqual([
      { messageId: "m1", fileIds: ["f1", "f2"], startIndex: 0 },
      { messageId: "m2", fileIds: ["f3", "f4"], startIndex: 2 },
    ]);
    expect(groups.byMessage.get("m1")).toEqual([group]);
    expect(groups.byMessage.get("m2")).toEqual([group]);
  });

  it("never truncates a cross-Message group at ten Files", () => {
    const files = records(
      ...Array.from({ length: 12 }, (_, index) =>
        pdf(`f${index + 1}`, `西湖晨读 · 第${index + 1}课.pdf`),
      ),
    );
    const inputs: DocumentMessageInput[] = [
      {
        message: messageOf("m1"),
        fileIds: ["f1", "f2", "f3", "f4", "f5", "f6"],
      },
      {
        message: messageOf("m2"),
        fileIds: ["f7", "f8", "f9", "f10", "f11", "f12"],
      },
    ];
    const groups = groupDocumentMessages(inputs, files, "c1");
    expect(groups.groups).toHaveLength(1);
    expect(groups.groups[0]?.total).toBe(12);
    expect(groups.groups[0]?.fileIds).toHaveLength(12);
    expect(groups.groups[0]?.parts[1]).toEqual({
      messageId: "m2",
      fileIds: ["f7", "f8", "f9", "f10", "f11", "f12"],
      startIndex: 6,
    });
  });

  it("keeps the group key and state stable when a fourth and fifth File arrive", () => {
    const files = records(
      pdf("f1", "西湖晨读 · 学生版.pdf"),
      pdf("f2", "西湖晨读 · 教师版.pdf"),
      pdf("f3", "西湖晨读 · 听力练习.pdf"),
      pdf("f4", "西湖晨读 · 写作自评表.pdf"),
      pdf("f5", "西湖晨读 · 课堂流程.pdf"),
    );
    const first = messageOf("m1", { files: ["f1", "f2"] });
    const second = messageOf("m2", { files: ["f3"] });
    const before = groupDocumentMessages(
      [
        { message: first, fileIds: ["f1", "f2"] },
        { message: second, fileIds: ["f3"] },
      ],
      files,
      "c1",
    );
    expect(before.groups[0]?.foldable).toBe(false);
    const key = before.groups[0]?.key;
    const controller = createFoldController();
    expect(key).toBeDefined();
    act(() => controller.toggle(key!, false));

    const third = messageOf("m3", { files: ["f4"] });
    const fourth = messageOf("m4", { files: ["f5"] });
    const after = groupDocumentMessages(
      [
        { message: first, fileIds: ["f1", "f2"] },
        { message: second, fileIds: ["f3"] },
        { message: third, fileIds: ["f4"] },
        { message: fourth, fileIds: ["f5"] },
      ],
      files,
      "c1",
    );
    expect(after.groups[0]?.key).toBe(key);
    expect(after.groups[0]?.total).toBe(5);
    expect(after.groups[0]?.foldable).toBe(true);
    // The reader's remembered choice is keyed by identity, not position/count.
    expect(controller.isOpen(key!, true)).toBe(false);
    act(() => controller.toggle(key!, true));
    expect(controller.isOpen(key!, true)).toBe(true);
  });

  it("joins a Message only when it is pure documents from the same Bot, acting identity, and non-empty run", () => {
    const files = records(
      pdf("f1", "a.pdf"),
      pdf("f2", "b.pdf"),
      pdf("f3", "c.pdf"),
      pdf("f4", "d.pdf"),
      fileOf("img", "a.png", "image/png"),
    );
    const cases: Array<{
      label: string;
      first?: Partial<Message>;
      second?: Partial<Message>;
      secondFiles?: string[];
    }> = [
      { label: "different bot", second: { author: { kind: "bot", id: "b2" } } },
      { label: "different acting identity", second: { acting: "u2" } },
      { label: "missing run", first: { run: null }, second: { run: null } },
      { label: "empty run", first: { run: "" }, second: { run: "" } },
      { label: "whitespace run", first: { run: "  " }, second: { run: "  " } },
      { label: "different run", first: { run: "r1" }, second: { run: "r2" } },
      { label: "User message", second: { author: { kind: "user", id: "u1" }, acting: null } },
      { label: "text in the second Message", second: { text: "说明" } },
      { label: "text in the first Message", first: { text: "说明" } },
      { label: "card in the second Message", second: { card: { kind: "page" } } },
      {
        label: "handoff",
        second: { handoff: { root: "m1", hop: 1, path: ["b1", "b2"], command: "c" } },
      },
      {
        label: "automation attribution",
        second: { automation: { id: "auto1", name: "Daily" } },
      },
      {
        label: "run details and reply entry",
        second: {
          run_summary: {
            run: "r1",
            action_count: 1,
            has_reasoning: false,
            has_details: true,
          },
        },
      },
      { label: "reply quote", second: { reply_to: "m0" } },
      {
        label: "created bots",
        second: {
          run_summary: {
            run: "r1",
            action_count: 0,
            has_reasoning: false,
            has_details: true,
            created_bots: [{ bot: "b2", instructions_failed: false }],
          },
        },
      },
      { label: "mixed media", secondFiles: ["f3", "img"] },
      { label: "different chat", second: { chat: "c2" } },
    ];
    for (const testCase of cases) {
      const first = messageOf("m1", { files: ["f1", "f2"], ...testCase.first });
      const second = messageOf("m2", { files: ["f3", "f4"], ...testCase.second });
      const secondFiles = testCase.secondFiles ?? ["f3", "f4"];
      const groups = groupDocumentMessages(
        [
          { message: first, fileIds: ["f1", "f2"] },
          { message: second, fileIds: secondFiles },
        ],
        files,
        "c1",
      );
      expect(groups.groups.length, testCase.label).toBeGreaterThanOrEqual(2);
      expect(new Set(groups.groups).size, testCase.label).toBe(groups.groups.length);
    }
  });

  it("breaks at a caller-proven boundary, a recorded history gap, or a compaction mark", () => {
    const files = records(pdf("f1", "a.pdf"), pdf("f2", "b.pdf"));
    const first = messageOf("m1", { files: ["f1"] });
    const second = messageOf("m2", { files: ["f2"] });
    const boundary = groupDocumentMessages(
      [
        { message: first, fileIds: ["f1"] },
        { message: second, fileIds: ["f2"], breakBefore: true },
      ],
      files,
      "c1",
    );
    expect(boundary.groups).toHaveLength(2);
    expect(locateDocumentRow(document, "m1", "f1")).toBeNull();

    const compacted = groupDocumentMessages(
      [
        { message: messageOf("m1", { files: ["f1"], compacted: true }), fileIds: ["f1"] },
        { message: second, fileIds: ["f2"] },
      ],
      files,
      "c1",
    );
    expect(compacted.groups).toHaveLength(2);
  });

  it("does not join pure documents across an intervening non-document Message", () => {
    const files = records(pdf("f1", "a.pdf"), pdf("f2", "b.pdf"), pdf("f3", "c.pdf"));
    const groups = groupDocumentMessages(
      [
        { message: messageOf("m1", { files: ["f1"] }), fileIds: ["f1"] },
        { message: messageOf("m2", { text: "here", files: ["f2"] }), fileIds: ["f2"] },
        { message: messageOf("m3", { files: ["f3"] }), fileIds: ["f3"] },
      ],
      files,
      "c1",
    );
    expect(groups.groups).toHaveLength(3);
    expect(groups.byMessage.get("m2")).toHaveLength(1);
    expect(groups.byMessage.get("m3")?.[0]?.total).toBe(1);
  });

  it("groups consecutive documents inside a mixed Message into separate runs", () => {
    const files = records(
      pdf("f1", "a.pdf"),
      pdf("f2", "b.pdf"),
      fileOf("img", "a.png", "image/png"),
      pdf("f3", "c.pdf"),
      pdf("f4", "d.pdf"),
      fileOf("a1", "voice.mp3", "audio/mpeg"),
    );
    const mixed = messageOf("m1", {
      text: "mixed",
      files: ["f1", "f2", "img", "f3", "f4", "a1"],
    });
    const groups = groupDocumentMessages(
      [{ message: mixed, fileIds: ["f1", "f2", "img", "f3", "f4", "a1"] }],
      files,
      "c1",
    );
    expect(groups.groups.map((group) => group.fileIds)).toEqual([
      ["f1", "f2"],
      ["f3", "f4"],
    ]);
    expect(groups.byMessage.get("m1")).toHaveLength(2);
  });

  it("keeps a Message whose metadata has not arrived out of a group, then places the row when it arrives", () => {
    const filesWithout = records(pdf("f1", "a.pdf"), fileOf("f2", "b.pdf", "application/pdf"));
    const first = messageOf("m1", { files: ["f1"] });
    const second = messageOf("m2", { files: ["f2"] });
    expect(isPureDocumentMessage(second, ["f2"], {})).toBe(false);
    const partial = groupDocumentMessages(
      [
        { message: first, fileIds: ["f1"] },
        { message: second, fileIds: ["f2"] },
      ],
      { f1: filesWithout.f1! },
      "c1",
    );
    expect(partial.groups).toHaveLength(1);
    expect(partial.groups[0]?.fileIds).toEqual(["f1"]);

    const complete = groupDocumentMessages(
      [
        { message: first, fileIds: ["f1"] },
        { message: second, fileIds: ["f2"] },
      ],
      filesWithout,
      "c1",
    );
    expect(complete.groups).toHaveLength(1);
    expect(complete.groups[0]?.fileIds).toEqual(["f1", "f2"]);
    expect(complete.groups[0]?.parts).toEqual([
      { messageId: "m1", fileIds: ["f1"], startIndex: 0 },
      { messageId: "m2", fileIds: ["f2"], startIndex: 1 },
    ]);
  });
});

describe("fold state", () => {
  it("defaults foldable groups closed and non-foldable groups open", () => {
    expect(foldGroupOpen(undefined, false)).toBe(true);
    expect(foldGroupOpen(undefined, true)).toBe(false);
  });

  it("keeps manual and automatic opening distinct and clears the automatic mark on a manual toggle", () => {
    const controller = createFoldController();
    expect(act(() => controller.autoExpand("g1", true))).toBe(true);
    expect(controller.isOpen("g1", true)).toBe(true);
    expect(controller.isAutoExpanded("g1")).toBe(true);
    // A second locate does not stack another state.
    expect(act(() => controller.autoExpand("g1", true))).toBe(false);

    // A manual toggle is the reader's own choice and clears the automatic mark.
    act(() => controller.toggle("g1", true));
    expect(controller.isOpen("g1", true)).toBe(false);
    expect(controller.isAutoExpanded("g1")).toBe(false);
    expect(act(() => controller.collapseAuto("g1"))).toBe(false);

    act(() => controller.toggle("g1", true));
    expect(controller.isOpen("g1", true)).toBe(true);
    expect(controller.isAutoExpanded("g1")).toBe(false);
  });

  it("folds back only groups a locate opened and the reader never touched", () => {
    const controller = createFoldController();
    act(() => controller.autoExpand("located", true));
    act(() => controller.autoExpand("touched", true));
    act(() => controller.toggle("touched", true));
    act(() => controller.toggle("touched", true));
    // The manual toggle cleared the touched group's automatic marker.
    expect(controller.autoExpandedKeys().sort()).toEqual(["located"]);

    expect(act(() => foldAutoExpandedGroups(controller))).toEqual(["located"]);
    expect(controller.isOpen("located", true)).toBe(false);
    expect(controller.isOpen("touched", true)).toBe(true);
    expect(controller.isAutoExpanded("touched")).toBe(false);
  });

  it("returns to a reader's earlier closed choice after a locate opens the group automatically", () => {
    const controller = createFoldController();
    act(() => controller.toggle("g1", true));
    act(() => controller.toggle("g1", true));
    expect(controller.isOpen("g1", true)).toBe(false);
    act(() => controller.autoExpand("g1", true));
    expect(controller.isOpen("g1", true)).toBe(true);
    act(() => controller.collapseAuto("g1"));
    expect(controller.isOpen("g1", true)).toBe(false);
  });

  it("moves a manual choice to the new group identity and keeps it manual", () => {
    const controller = createFoldController();
    act(() => controller.toggle("old", true));
    // The active row may auto-open the new key around the same prepend.
    act(() => controller.autoExpand("new", true));
    act(() => controller.adoptState("old", "new"));
    expect(controller.isOpen("new", true)).toBe(true);
    expect(controller.isAutoExpanded("new")).toBe(false);
    expect(controller.isAutoExpanded("old")).toBe(false);
    expect(act(() => foldAutoExpandedGroups(controller))).toEqual([]);
    expect(controller.isOpen("new", true)).toBe(true);
  });

  it("moves a manual close with an automatic hold and folds back to closed on return", () => {
    const controller = createFoldController();
    act(() => controller.toggle("old", true));
    act(() => controller.toggle("old", true));
    act(() => controller.autoExpand("new", true));
    act(() => controller.adoptState("old", "new"));
    expect(controller.isOpen("new", true)).toBe(true);
    expect(controller.isAutoExpanded("new")).toBe(true);
    expect(act(() => foldAutoExpandedGroups(controller))).toEqual(["new"]);
    expect(controller.isOpen("new", true)).toBe(false);
  });

  it("moves an automatic locate onto the new key without losing its marker", () => {
    const controller = createFoldController();
    act(() => controller.autoExpand("old", true));
    act(() => controller.adoptState("old", "new"));
    expect(controller.isAutoExpanded("new")).toBe(true);
    expect(controller.isOpen("old", true)).toBe(false);
    expect(act(() => foldAutoExpandedGroups(controller))).toEqual(["new"]);
    expect(controller.isOpen("new", true)).toBe(false);
  });

  it("reducer helpers keep the same transitions", () => {
    const opened = toggleFoldGroup(undefined, true);
    expect(opened).toEqual({ userOpen: true, autoOpen: false });
    const auto = { ...opened, userOpen: false, autoOpen: true };
    expect(collapseAutoFoldGroup(auto)).toEqual({ userOpen: false });
  });
});

describe("locating a folded row", () => {
  function fixture() {
    // One continuous sheet lives in the first Message's article; rows from the
    // second Message name it through data-source-message.
    document.body.innerHTML = `
      <article data-message="m1">
        <div class="message-docs" data-doc-group="doc:c1:m1:f1" data-foldable="true">
          <button class="message-docs__head" type="button">View all 6 files</button>
          <div data-file="f1" data-source-message="m1"><button>f1</button></div>
          <div data-file="f2" data-source-message="m1"><button>f2</button></div>
          <div data-file="f3" data-source-message="m1" hidden><button>f3</button></div>
          <div data-file="f4" data-source-message="m1" hidden><button>f4</button></div>
          <div data-file="f5" data-source-message="m2" hidden><button>f5</button></div>
          <div data-file="f6" data-source-message="m2" hidden><button>f6</button></div>
        </div>
      </article>
      <article data-message="m2"><div class="chat__body"></div></article>
    `;
  }

  it("finds a row by its original Message and File id, including a row of a cross-Message group in the first sheet", () => {
    fixture();
    const row = locateDocumentRow(document, "m2", "f5");
    expect(row?.dataset.file).toBe("f5");
    expect(row?.dataset.sourceMessage).toBe("m2");
    expect(row?.closest("article[data-message]")?.getAttribute("data-message")).toBe("m1");
    expect(locateDocumentRow(document, "m2", "missing")).toBeNull();
    expect(locateDocumentRow(document, "missing", "f1")).toBeNull();
  });

  it("still finds a row from a caller that only scopes its article", () => {
    document.body.innerHTML = `
      <article data-message="m1">
        <div class="message-docs" data-doc-group="doc:c1:m1:f1" data-foldable="false">
          <div data-file="f1"><button>f1</button></div>
        </div>
      </article>
    `;
    expect(locateDocumentRow(document, "m1", "f1")?.dataset.file).toBe("f1");
  });

  it("opens a folded group with the automatic marker and resolves ready after the commit", async () => {
    fixture();
    const controller = createFoldController();
    const located = revealDocumentFile({
      root: document,
      messageId: "m2",
      fileId: "f5",
      controller,
    });
    expect(located.row?.dataset.file).toBe("f5");
    expect(located.groupKey).toBe("doc:c1:m1:f1");
    expect(located.foldable).toBe(true);
    expect(located.autoExpanded).toBe(true);
    await located.ready;
    expect(controller.isAutoExpanded("doc:c1:m1:f1")).toBe(true);
    expect(controller.isOpen("doc:c1:m1:f1", true)).toBe(true);
    expect(document.activeElement).toBe(document.body);
  });

  it("opens a folded image group through its own key with the same controller", async () => {
    document.body.innerHTML = `
      <article data-message="m1">
        <div class="message-images" data-enhanced="true" data-layout="two"
          data-open="false" data-fold-key="img:c1:m1:i1" data-foldable="true">
          <button class="message-image" data-file="i1" data-source-message="m1">i1</button>
          <button class="message-image" data-file="i2" data-source-message="m1">i2</button>
        </div>
      </article>
    `;
    const controller = createFoldController();
    const located = revealDocumentFile({
      root: document,
      messageId: "m1",
      fileId: "i2",
      controller,
    });
    expect(located.row?.dataset.file).toBe("i2");
    expect(located.groupKey).toBe("img:c1:m1:i1");
    expect(located.foldable).toBe(true);
    expect(located.autoExpanded).toBe(true);
    await located.ready;
    expect(controller.isAutoExpanded("img:c1:m1:i1")).toBe(true);
    expect(controller.isOpen("img:c1:m1:i1", true)).toBe(true);
  });

  it("finds the real row of an empty continuation Message and its Page Card", () => {
    document.body.innerHTML = `
      <article data-message="m1">
        <div class="chat__body">
          <div class="message-docs" data-doc-group="doc:c1:m1:f1" data-foldable="true">
            <div class="message-docs__row" data-file="f3" data-source-message="m2"><button>f3</button></div>
          </div>
        </div>
      </article>
      <article data-message="m2"><div class="chat__body"></div></article>
      <article data-message="m3">
        <div class="chat__body">
          <button class="page-card" data-page="pg1">Lesson</button>
        </div>
      </article>
    `;
    expect(messagePaperTarget(document, "m1")?.matches("article")).toBe(true);
    const continuation = messagePaperTarget(document, "m2");
    expect(continuation?.dataset.file).toBe("f3");
    expect(continuation?.dataset.sourceMessage).toBe("m2");
    expect(locatePageCard(document, "m3", "pg1")?.dataset.page).toBe("pg1");
  });
});
