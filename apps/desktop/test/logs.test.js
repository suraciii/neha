const assert = require("node:assert/strict");
const path = require("node:path");
const test = require("node:test");

const logs = require("../src/logs");

test("the log lives in the platform logs directory", () => {
  const directory = path.join("/tmp", "logs");
  const app = { getPath: (name) => (name === "logs" ? directory : "/tmp") };
  assert.equal(logs.logFile(app), path.join(directory, "neha-desktop.log"));
  assert.equal(logs.MAX_BYTES, 5 * 1024 * 1024);
});

test("an invitation secret is never logged", () => {
  const invite = "http://127.0.0.1:7337/invite#s3cret-value";
  assert.equal(logs.redactUrl(invite), "http://127.0.0.1:7337");
  assert.equal(
    logs.redactText(`loading ${invite}`),
    "loading http://127.0.0.1:7337/invite#<redacted>",
  );
  assert.equal(logs.redactText("no invitation here"), "no invitation here");
});

test("a startup failure can show the last non-empty lines", () => {
  const text = ["one", "", "two", "three", ""].join("\n");
  assert.equal(logs.tailText(text, 2), "two\nthree");
  assert.equal(logs.tailText("", 20), "");
});
