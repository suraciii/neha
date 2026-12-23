// The saved Space list's fixed refusals: each carries a stable code beside the
// English sentence older renderers still show.
const assert = require("node:assert/strict");
const { test } = require("node:test");
const { loadMain } = require("./support/main-harness");

const plain = (value) => JSON.parse(JSON.stringify(value));

test("removeSpace refuses the Local Space and an unknown Space with codes", async (t) => {
  const main = loadMain(t);
  assert.deepEqual(plain(await main.context.removeSpace("local")), {
    ok: false,
    code: "spaces.remove.local",
    message: "the Local Space cannot be removed from this app",
  });
  assert.deepEqual(plain(await main.context.removeSpace("https://missing.example")), {
    ok: false,
    code: "spaces.remove.not_saved",
    message: "that Space is not saved here",
  });
});

test("renameSpace refuses the Local Space with a code", (t) => {
  const main = loadMain(t);
  assert.deepEqual(plain(main.context.renameSpace("local", "Home")), {
    ok: false,
    code: "spaces.rename.local",
    message: "the Local Space has no name",
  });
});
