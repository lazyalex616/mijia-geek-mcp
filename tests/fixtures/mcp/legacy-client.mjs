// Operator/CI-only acceptance for the staged Rust executable. The previous
// client SDK runs outside the package and uses a fresh, disconnected process.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { StdioClientTransport, getDefaultEnvironment } from '@modelcontextprotocol/sdk/client/stdio.js';
import { StreamableHTTPClientTransport } from '@modelcontextprotocol/sdk/client/streamableHttp.js';

const [file, build] = process.argv.slice(2);
assert.ok(file && build, 'expected a staged binary and its version');
const command = resolve(file);
const cwd = dirname(command);
const fixture = async name => JSON.parse(await readFile(new URL(name, import.meta.url), 'utf8'));
const [{ tools }, pairs] = await Promise.all([fixture('catalog.json'), fixture('calls.json')]);
const expectedNames = tools.map(tool => tool.name);
assert.equal(new Set(expectedNames).size, 32);
assert.equal(expectedNames.length, 32);
const versions = ['2025-03-26', '2025-06-18'];
const root = await mkdtemp(join(tmpdir(), 'mijia-native-client-'));
const env = {
  ...getDefaultEnvironment(), GATEWAY_URL: '', OH_MY_SAGE_STATE_DIR: root,
  MCP_HTTP_HOST: '127.0.0.1', MCP_HTTP_PORT: '0', MCP_TRANSPORT: 'stdio', MCP_AUTH_TOKEN: '',
};

// Client.connect normally proposes the SDK's newest revision. Override just
// the proposal, keeping its initialization, callbacks and validators intact.
class LegacyClient extends Client {
  constructor(version) {
    super({ name: 'legacy-fixture', version: '1' });
    this.proposed = version;
  }
  async request(frame, schema, options) {
    if (frame.method !== 'initialize') return super.request(frame, schema, options);
    const reply = await super.request({ ...frame, params: { ...frame.params, protocolVersion: this.proposed } }, schema, options);
    assert.equal(reply.protocolVersion, this.proposed);
    return reply;
  }
}

async function check(transport, version, mode) {
  const client = new LegacyClient(version);
  const options = { timeout: 15000 };
  try {
    await client.connect(transport, options);
    assert.equal(client.getServerVersion().name, 'mijia-geek');
    assert.equal(client.getServerVersion().version, build);
    const { tools: actual } = await client.listTools({}, options);
    assert.deepEqual(actual.map(tool => tool.name).sort(), [...expectedNames].sort());
    for (const tool of actual) {
      const expected = tools.find(item => item.name === tool.name);
      for (const key of ['title', 'description', 'annotations', 'inputSchema', 'outputSchema']) {
        assert.deepEqual(tool[key], expected[key], `${tool.name}.${key}`);
      }
    }
    for (const { request, response } of pairs.slice(0, 3)) {
      assert.ok(expectedNames.includes(request.params.name));
      const result = await client.callTool(request.params, undefined, options);
      assert.deepEqual(result, response.result);
    }
    // These paths need neither a session with a hub nor a gateway credential.
    // Preserve the SDK's own output validators for every successful result.
    const call = async (name, args) => {
      const result = await client.callTool({ name, arguments: args }, undefined, options);
      assert.notEqual(result.isError, true, name);
      assert.ok(result.structuredContent, name);
      return result.structuredContent;
    };
    const invalid = await call('mijia_validate_graph', { graph: { id: 'demo', nodes: [{}] } });
    assert.equal(invalid.valid, false);
    assert.ok(invalid.errorCount > 0);
    const ambiguous = pairs.find(pair => pair.case === 'ambiguous validation input');
    assert.deepEqual(await client.callTool(ambiguous.request.params, undefined, options), ambiguous.response.result);
    const { draftId } = await call('mijia_graph_draft_begin', { name: 'Synthetic' });
    const node = { id: 'start', type: 'onLoad', cfg: {}, inputs: {}, outputs: { output: [] }, props: {} };
    const batch = { draftId, nodes: [node] };
    assert.equal((await call('mijia_graph_draft_append', batch)).appended, 1);
    assert.equal((await call('mijia_graph_draft_append', batch)).appended, 0);
    assert.equal((await call('mijia_graph_draft_status', { draftId })).nodeCount, 1);
    assert.equal((await call('mijia_graph_draft_discard', { draftId })).discarded, true);
    if (mode === 'http') {
      assert.ok(transport.sessionId);
      await transport.terminateSession();
    }
    console.log(`${mode} ${version}: ${actual.length} tools, disconnected calls, validation and isolated drafts accepted`);
  } finally {
    await client.close();
  }
}

async function checkHttp() {
  const child = spawn(command, ['--http'], { cwd, env, windowsHide: true, stdio: ['ignore', 'ignore', 'pipe'] });
  const lines = createInterface({ input: child.stderr });
  const exit = once(child, 'exit');
  const timer = setTimeout(() => child.kill('SIGKILL'), 90000);
  try {
    const [line] = await once(lines, 'line', { signal: AbortSignal.timeout(15000) });
    const endpoint = /^mijia-geek-mcp listening on (127\.0\.0\.1:\d+\/mcp)$/.exec(line);
    assert.ok(endpoint, 'missing loopback endpoint');
    const url = new URL(`http://${endpoint[1]}`);
    for (const method of ['GET', 'HEAD']) {
      const health = await fetch(new URL('/healthz', url), { method, signal: AbortSignal.timeout(5000) });
      assert.equal(health.status, 200);
      if (method === 'GET') assert.deepEqual(await health.json(), { ok: true, connected: false });
      else assert.equal(await health.text(), '');
    }
    for (const version of versions) await check(new StreamableHTTPClientTransport(url), version, 'http');
  } finally {
    lines.close();
    child.kill('SIGTERM');
    const kill = setTimeout(() => child.kill('SIGKILL'), 5000);
    const [code] = await exit.finally(() => { clearTimeout(timer); clearTimeout(kill); });
    if (process.platform !== 'win32') assert.equal(code, 0, 'HTTP shutdown did not complete cleanly');
  }
}

try {
  for (const version of versions) await check(new StdioClientTransport({ command, cwd, env }), version, 'stdio');
  await checkHttp();
} finally {
  await rm(root, { recursive: true, force: true });
}
