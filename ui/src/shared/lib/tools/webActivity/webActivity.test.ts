import { describe, expect, it } from "vitest";
import {
  isWebTool,
  webActionSources,
  webActivitiesOf,
  webActivityTarget,
  webFetchPageFromOutput,
  webSearchSourcesFromOutput,
  webSourceHref,
  webSourcesOf,
} from "./webActivity";

const searchOutput = JSON.stringify({
  results: [
    {
      title: "Lisbon weather",
      url: "https://weather.example/lisbon",
      snippet: "Sunny all week.",
      summary: "Longer summary.",
    },
    { title: "Plain page", url: "http://plain.example/page" },
    { title: "Script", url: "javascript:alert(1)" },
    { title: "Credentials", url: "https://user:pass@secret.example/page" },
  ],
  note: "Use only these result URLs as sources; never invent links.",
});

describe("web tool helpers", () => {
  it("recognizes only the built-in web tools, never an MCP server's name", () => {
    expect(isWebTool("web_search", null)).toBe(true);
    expect(isWebTool("web_fetch", undefined)).toBe(true);
    expect(isWebTool("web_search", "server-1")).toBe(false);
    expect(isWebTool("shell", null)).toBe(false);
  });

  it("opens only http(s) URLs the external link rule accepts", () => {
    expect(webSourceHref("https://example.com/page")).toBe("https://example.com/page");
    expect(webSourceHref("http://127.0.0.1:8080/page")).toBe("http://127.0.0.1:8080/page");
    expect(webSourceHref("http://example.com/page")).toBeNull();
    expect(webSourceHref("javascript:alert(1)")).toBeNull();
    expect(webSourceHref("data:text/html,hi")).toBeNull();
    expect(webSourceHref("https://user:pass@example.com/")).toBeNull();
    expect(webSourceHref("file:///etc/passwd")).toBeNull();
  });

  it("reads a search tool's http(s) results and drops the rest", () => {
    const sources = webSearchSourcesFromOutput(searchOutput);
    expect(sources.map((source) => source.url)).toEqual([
      "https://weather.example/lisbon",
      "http://plain.example/page",
    ]);
    expect(sources[0]?.title).toBe("Lisbon weather");
    expect(sources[0]?.snippet).toBe("Sunny all week.");
    // A clipped, malformed, or non-JSON output yields no sources rather than
    // throwing.
    expect(webSearchSourcesFromOutput("{not json")).toEqual([]);
    expect(webSearchSourcesFromOutput("")).toEqual([]);
    expect(webSearchSourcesFromOutput(null)).toEqual([]);
  });

  it("keeps a source's title and bounds a long one", () => {
    const [source] = webSourcesOf([
      { title: "x".repeat(400), url: "https://example.com/a", snippet: "y".repeat(900) },
    ]);
    expect(source?.title.length).toBe(120);
    expect(source?.title.endsWith("…")).toBe(true);
    expect(source?.snippet?.length).toBe(200);
    expect(webSourcesOf([{ title: "", url: "https://example.com/a" }])[0]?.title).toBe(
      "https://example.com/a",
    );
  });

  it("reads the page a web_fetch returned and its link", () => {
    const output = JSON.stringify({
      title: "Example page",
      url: "https://example.com/page",
      offset: 0,
      total_chars: 42,
      next_offset: null,
      content: "Hello",
    });
    expect(webFetchPageFromOutput(output)).toEqual({
      title: "Example page",
      url: "https://example.com/page",
    });
    expect(webFetchPageFromOutput("nope")).toBeNull();
    expect(webActionSources("web_fetch", null, output)).toEqual([
      { title: "Example page", url: "https://example.com/page" },
    ]);
    expect(webActionSources("web_search", null, searchOutput)).toHaveLength(2);
    expect(webActionSources("web_search", "server-1", searchOutput)).toEqual([]);
  });

  it("bounds and filters native web activities", () => {
    const activities = webActivitiesOf([
      {
        kind: "search",
        queries: ["lisbon weather", "  ", "another query"],
        sources: [
          { title: "Lisbon", url: "https://example.com/lisbon" },
          { title: "Bad", url: "javascript:alert(1)" },
        ],
      },
      { kind: "fetch", url: "https://example.com/page" },
      { kind: "fetch", url: "file:///etc/passwd" },
      { kind: "other", queries: ["x"] },
      "not an object",
    ]);
    expect(activities).toHaveLength(2);
    expect(activities[0]).toEqual({
      kind: "search",
      queries: ["lisbon weather", "another query"],
      sources: [{ title: "Lisbon", url: "https://example.com/lisbon" }],
    });
    expect(activities[1]).toEqual({ kind: "fetch", url: "https://example.com/page" });
    expect(webActivitiesOf(undefined)).toEqual([]);
    expect(webActivityTarget(activities[0]!)).toBe("lisbon weather · another query");
    expect(webActivityTarget(activities[1]!)).toBe("https://example.com/page");
  });
});
