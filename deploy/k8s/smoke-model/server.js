'use strict';

const http = require('node:http');
const { randomUUID } = require('node:crypto');

const port = Number(process.env.PORT || 8080);

function textOf(content) {
  if (typeof content === 'string') return content;
  if (!Array.isArray(content)) return '';
  return content.map((part) => (part && typeof part.text === 'string' ? part.text : '')).join('\n');
}

function commandOf(messages) {
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const message = messages[index];
    if (!message || message.role !== 'user') continue;
    const match = textOf(message.content).match(/SMOKE_SHELL:\s*([\s\S]*)/);
    if (match && match[1].trim()) return match[1].trim();
  }
  return 'true';
}

function toolResultOf(messages) {
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const message = messages[index];
    if (message && message.role === 'tool') return textOf(message.content);
  }
  return '';
}

function sendSse(response, chunks) {
  response.writeHead(200, {
    'content-type': 'text/event-stream',
    'cache-control': 'no-cache',
    connection: 'close',
  });
  for (const chunk of chunks) response.write(`data: ${JSON.stringify(chunk)}\n\n`);
  response.end('data: [DONE]\n\n');
}

function usage() {
  return { prompt_tokens: 10, completion_tokens: 5, total_tokens: 15 };
}

const server = http.createServer((request, response) => {
  const url = new URL(request.url || '/', 'http://smoke.local');
  if (request.method === 'GET' && url.pathname === '/v1/models') {
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({
      object: 'list',
      data: [{ id: 'smoke-model', object: 'model', created: 0, owned_by: 'neha-smoke' }],
    }));
    return;
  }
  if (request.method !== 'POST' || url.pathname !== '/v1/chat/completions') {
    response.writeHead(404, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ error: { message: 'not found' } }));
    return;
  }

  let body = '';
  request.setEncoding('utf8');
  request.on('data', (chunk) => { body += chunk; });
  request.on('end', () => {
    let parsed;
    try {
      parsed = JSON.parse(body);
    } catch {
      response.writeHead(400, { 'content-type': 'application/json' });
      response.end(JSON.stringify({ error: { message: 'invalid JSON' } }));
      return;
    }
    const messages = Array.isArray(parsed.messages) ? parsed.messages : [];
    const id = `chatcmpl-${randomUUID()}`;
    const base = { id, object: 'chat.completion.chunk', created: 0, model: 'smoke-model' };
    const hasToolResult = messages.some((message) => message && message.role === 'tool');

    if (hasToolResult) {
      const text = toolResultOf(messages);
      sendSse(response, [
        { ...base, choices: [{ index: 0, delta: { role: 'assistant', content: text }, finish_reason: null }] },
        { ...base, choices: [{ index: 0, delta: {}, finish_reason: 'stop' }], usage: usage() },
      ]);
      return;
    }

    const callId = `call-${randomUUID()}`;
    const args = JSON.stringify({ command: commandOf(messages) });
    sendSse(response, [
      {
        ...base,
        choices: [{
          index: 0,
          delta: {
            role: 'assistant',
            tool_calls: [{
              index: 0,
              id: callId,
              type: 'function',
              function: { name: 'shell', arguments: args },
            }],
          },
          finish_reason: null,
        }],
      },
      { ...base, choices: [{ index: 0, delta: {}, finish_reason: 'tool_calls' }], usage: usage() },
    ]);
  });
});

server.listen(port, '0.0.0.0', () => {
  console.log(`smoke model listening on ${port}`);
});
