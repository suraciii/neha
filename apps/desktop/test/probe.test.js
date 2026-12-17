const assert = require("node:assert/strict");
const http = require("node:http");
const test = require("node:test");

const { probe, request, send, target } = require("../src/probe");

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

test("an IPv6 loopback Space keeps its bracketed Host", () => {
  const { options } = target("http://[::1]:7337/");
  assert.equal(options.hostname, "::1");
  assert.equal(options.headers.host, "[::1]:7337");
});

test("a POST reaches loopback with the original Host and body", async () => {
  let seen;
  let body = "";
  const server = http.createServer((request, response) => {
    seen = request.headers.host;
    request.on("data", (chunk) => {
      body += chunk;
    });
    request.on("end", () => {
      response.writeHead(200, { "content-type": "application/json" });
      response.end("{}");
    });
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const port = server.address().port;
  try {
    const answer = await send(`http://work.localhost:${port}`, {
      method: "POST",
      path: "/api/logout/space",
      headers: { "content-type": "application/json" },
      body: "{}",
    });
    assert.equal(answer.status, 200);
    assert.equal(seen, `work.localhost:${port}`);
    assert.equal(body, "{}");
  } finally {
    await new Promise((resolve) => server.close(resolve));
  }
});

test("a JSON request returns the bounded answer with the original Host", async () => {
  let authorization;
  const server = http.createServer((request, response) => {
    authorization = request.headers.authorization;
    assert.equal(request.headers.host, `neha-abc.localhost:${server.address().port}`);
    response.writeHead(200, {
      "content-type": "application/json",
      "set-cookie": "neha_host=session-token; Path=/; HttpOnly",
    });
    response.end('{"ticket":"secret"}');
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  try {
    const answer = await request(`http://neha-abc.localhost:${server.address().port}`, {
      method: "POST",
      path: "/api/computer/ticket",
      headers: { authorization: "Bearer host-token" },
      body: "",
    });
    assert.equal(answer.status, 200);
    assert.equal(answer.body, '{"ticket":"secret"}');
    assert.deepEqual(answer.headers["set-cookie"], ["neha_host=session-token; Path=/; HttpOnly"]);
    assert.equal(answer.headers["content-type"], "application/json");
    assert.equal(authorization, "Bearer host-token");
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
