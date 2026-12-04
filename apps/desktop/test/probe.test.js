const assert = require("node:assert/strict");
const http = require("node:http");
const test = require("node:test");

const { probe, target } = require("../src/probe");

test("a localhost Space is reached at loopback with its original Host", async () => {
  let seen;
  const server = http.createServer((request, response) => {
    seen = request.headers.host;
    response.writeHead(204);
    response.end();
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const port = server.address().port;
  try {
    const answer = await probe(`http://work.localhost:${port}/invite?x=1`);
    assert.equal(answer.status, 204);
    assert.equal(seen, `work.localhost:${port}`);
  } finally {
    await new Promise((resolve) => server.close(resolve));
  }
});

test("a Space with an ordinary host keeps it in the target", () => {
  const { options } = target("https://acme.example.com/chat");
  assert.equal(options.hostname, "acme.example.com");
  assert.equal(options.headers.host, "acme.example.com");
  assert.equal(options.path, "/chat");
});
