const assert = require("node:assert/strict");
const { test } = require("node:test");

const { formatSpaceTitle, parseSpaceTitle } = require("../src/title");

test("reads a Space's label and its waiting count", () => {
  assert.deepEqual(parseSpaceTitle("Acme — Neha"), { label: "Acme", waiting: 0 });
  assert.deepEqual(parseSpaceTitle("(2) Acme — Neha"), { label: "Acme", waiting: 2 });
});

test("reads the host a browser tab shows", () => {
  assert.deepEqual(parseSpaceTitle("acme.example — Neha"), {
    label: "acme.example",
    waiting: 0,
  });
});

test("reads a title that carries no suffix", () => {
  assert.deepEqual(parseSpaceTitle("Acme"), { label: "Acme", waiting: 0 });
  assert.deepEqual(parseSpaceTitle("(4) Acme"), { label: "Acme", waiting: 4 });
});

test("names no Space for an empty title", () => {
  assert.equal(parseSpaceTitle(""), null);
  assert.equal(parseSpaceTitle("   "), null);
  assert.equal(parseSpaceTitle(" — Neha"), null);
  assert.equal(parseSpaceTitle(undefined), null);
});

test("writes the shape it reads", () => {
  assert.equal(formatSpaceTitle("Acme", 0), "Acme — Neha");
  assert.equal(formatSpaceTitle("Acme", 2), "(2) Acme — Neha");
  assert.deepEqual(parseSpaceTitle(formatSpaceTitle("Acme", 7)), {
    label: "Acme",
    waiting: 7,
  });
});

test("counts nothing for a count that is not a positive whole number", () => {
  assert.equal(formatSpaceTitle("Acme", -3), "Acme — Neha");
  assert.equal(formatSpaceTitle("Acme", Number.NaN), "Acme — Neha");
  assert.equal(formatSpaceTitle("Acme", 2.7), "(2) Acme — Neha");
});
