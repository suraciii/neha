import { describe, expect, it } from "vitest";
import { externalLink } from "./externalLink";

describe("externalLink", () => {
  it("allows HTTPS, loopback HTTP, and safe mailto links", () => {
    const allowed: [string, string][] = [
      ["https://example.com/a?b=c", "https://example.com/a?b=c"],
      ["http://localhost:7337/healthz", "http://localhost:7337/healthz"],
      ["http://127.0.0.1:7337/healthz", "http://127.0.0.1:7337/healthz"],
      ["http://[::1]:7337/healthz", "http://[::1]:7337/healthz"],
      ["http://app.localhost:3000/", "http://app.localhost:3000/"],
      ["mailto:user@example.com", "mailto:user@example.com"],
      ["mailto:user@example.com?subject=Hello", "mailto:user@example.com?subject=Hello"],
      ["mailto:a@b?subject=x", "mailto:a@b?subject=x"],
      ["mailto:?subject=Hello", "mailto:?subject=Hello"],
      ["mailto:a@b.example,c@d.example", "mailto:a@b.example,c@d.example"],
      ["mailto:a@b%2Cc@d", "mailto:a@b%2Cc@d"],
    ];
    for (const [input, expected] of allowed) {
      expect(externalLink(input), input).toBe(expected);
    }
  });

  it("refuses foreign schemes, unsafe addresses, credentials, and mailto injection", () => {
    const refused: unknown[] = [
      "javascript:alert(1)",
      "data:text/html,hi",
      "file:///etc/passwd",
      "vbscript:msgbox(1)",
      "blob:https://example.com/a",
      "ftp://example.com/a",
      "ssh://host",
      "tel:+123",
      "neha://ui/desktop.html",
      "http://example.com/a",
      "http://192.168.1.2/",
      "http://0.0.0.0/",
      "http://[::]/",
      "http://[::ffff:127.0.0.1]/",
      "http://127.0.0.2/",
      "http://.localhost/",
      "http://localhost./",
      "http://foo.localhost.evil.com/",
      "http://localhost@evil.com/",
      "http://user:pass@localhost/",
      "https://user:pass@example.com/",
      "https://",
      "mailto:",
      "mailto:user",
      "mailto:user name@example.com",
      "mailto://evil.com",
      "mailto://evil.com?x=1",
      "mailto:///evil.com",
      "mailto:/foo",
      "mailto:\\foo",
      "mailto:-foo",
      "mailto:a@b,-x@y",
      "mailto:%2Dx@y?subject=1",
      "mailto:-x@y?subject=1",
      "mailto:a@b,//x@y",
      "mailto:a@b,",
      "mailto:a@b%2C-evil@x",
      "mailto:a@b%2c-evil@x?subject=1",
      "mailto:a@b%2C",
      "mailto:a@b%2C%2Ftmp@x",
      "mailto:a@b%ZZ",
      "mailto:a@b%2",
      "mailto:user@example.com%0aBcc:x@y.com",
      "mailto:user@example.com%0DBcc:x@y.com",
      "mailto:user@example.com%00",
      "mailto:us%09er@example.com",
      "not a url",
      "//example.com/a",
      "///example.com",
      "",
      " ",
      "https://example.com/\n",
      "https://example.com/\x7f",
      null,
      7,
      {},
    ];
    for (const url of refused) {
      expect(externalLink(url), String(url)).toBeNull();
    }
  });
});
