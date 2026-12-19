// Offline cutover rehearsal. Never accept an endpoint, token or state directory from the caller.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { StreamableHTTPClientTransport } from '@modelcontextprotocol/sdk/client/streamableHttp.js';

const [binary, previous] = process.argv.slice(2);
assert.ok(binary && previous, 'expected native executable and extracted oh-my-sage-mcp 0.2.0 folder');
const repo = fileURLToPath(new URL('../../', import.meta.url));
const metadata = JSON.parse(await readFile(join(previous, 'package.json'), 'utf8'));
assert.equal(metadata.name, 'oh-my-sage-mcp');
assert.equal(metadata.version, '0.2.0');
const native = [resolve(binary), '--http'];
const legacy = [process.execPath, resolve(previous, 'dist/mcp/mcp/cli.js'), '--http'];
const root = await mkdtemp(join(tmpdir(), 'mijia rollback '));
const state = join(root, 'private state');
const journal = join(state, 'pending', 'pending-writes.json');
const sample = await readFile(new URL('../fixtures/hub/pending.json', import.meta.url));
let active = null;
let endpoint;
let port = '0';

async function rollbackReady() {
  try {
    const pending = JSON.parse(await readFile(journal, 'utf8'));
    assert.ok(pending && typeof pending === 'object' && !Array.isArray(pending)
      && Object.keys(pending).length === 0, 'pending native operation requires review');
  } catch (error) {
    if (error.code !== 'ENOENT') throw error;
  }
}

async function phase(program, work) {
  assert.equal(active, null);
  if (program === legacy) await rollbackReady();
  const env = {
    ...Object.fromEntries(['SystemRoot', 'WINDIR', 'COMSPEC'].filter(k => process.env[k]).map(k => [k, process.env[k]])),
    HOME: root, USERPROFILE: root, LOCALAPPDATA: root, TEMP: root, TMP: root, TMPDIR: root,
    OH_MY_SAGE_STATE_DIR: state, MCP_HTTP_HOST: '127.0.0.1', MCP_HTTP_PORT: port,
    MCP_TRANSPORT: 'http', GATEWAY_URL: '', NO_PROXY: '*',
    ...(program === legacy ? { NODE_PATH: join(repo, 'node_modules') } : {}),
  };
  const child = spawn(program[0], program.slice(1), {
    cwd: root, env, windowsHide: true, stdio: ['ignore', 'ignore', 'pipe'],
  });
  active = child;
  const exited = once(child, 'exit');
  const lines = createInterface({ input: child.stderr });
  const client = new Client({ name: 'rollback-fixture', version: '1' });
  const timer = setTimeout(() => child.kill('SIGKILL'), 45000);
  try {
    const [banner] = await once(lines, 'line', { signal: AbortSignal.timeout(12000) });
    const match = /^(?:oh-my-sage MCP Server running on http:\/\/|mijia-geek-mcp listening on )127\.0\.0\.1:(\d+)\/mcp$/.exec(banner);
    assert.ok(match, 'child did not announce a loopback endpoint');
    port = match[1];
    const url = 'http://127.0.0.1:' + port + '/mcp';
    endpoint ??= url;
    assert.equal(url, endpoint);
    const transport = new StreamableHTTPClientTransport(new URL(url));
    await client.connect(transport, { timeout: 8000 });
    const info = client.getServerVersion();
    assert.equal(info.name, program === legacy ? 'oh-my-sage' : 'mijia-geek');
    if (program === legacy) assert.equal(info.version, '0.2.0');
    const call = async (name, args = {}) => {
      assert.ok(['mijia_status', 'mijia_graph_draft_begin', 'mijia_graph_draft_append',
        'mijia_graph_draft_status', 'mijia_graph_draft_discard'].includes(name));
      const result = await client.callTool({ name, arguments: args }, undefined, { timeout: 5000 });
      assert.notEqual(result.isError, true, name);
      return result.structuredContent;
    };
    assert.equal((await call('mijia_status')).connected, false);
    await work(call);
    await transport.terminateSession();
    console.log(info.name, info.version, 'disconnected, same endpoint, draft checks passed');
  } finally {
    lines.close();
    await client.close().catch(() => {});
    if (child.exitCode === null && child.signalCode === null) child.kill('SIGTERM');
    const force = setTimeout(() => child.kill('SIGKILL'), 4000);
    try {
      const [code] = await exited;
      if (process.platform !== 'win32') assert.equal(code, 0);
      active = null;
    } finally {
      clearTimeout(force);
      clearTimeout(timer);
    }
  }
}

const card = id => ({ id, type: 'onLoad', cfg: {}, inputs: {}, outputs: { output: [] }, props: {} });
let first, second;
try {
  await mkdir(state, { mode: 0o700 });
  await phase(legacy, async call => {
    first = (await call('mijia_graph_draft_begin', { name: 'Legacy demo' })).draftId;
    await call('mijia_graph_draft_append', { draftId: first, nodes: [card('a')] });
  });
  await phase(native, async call => {
    assert.deepEqual((await call('mijia_graph_draft_status', { draftId: first })).nodeIds, ['a']);
    await call('mijia_graph_draft_append', { draftId: first, nodes: [card('b')] });
    second = (await call('mijia_graph_draft_begin', { name: 'Native demo' })).draftId;
    await call('mijia_graph_draft_append', { draftId: second, nodes: [card('c')] });
  });
  await phase(legacy, async call => {
    for (const [draftId, ids] of [[first, ['a', 'b']], [second, ['c']]]) {
      const status = await call('mijia_graph_draft_status', { draftId });
      assert.deepEqual(status.nodeIds, ids);
      assert.equal(status.status, 'building');
    }
    await call('mijia_graph_draft_append', { draftId: second, nodes: [card('d')] });
  });

  // A legacy process cannot interpret a native pending operation. Never start
  // that process over a nonempty journal, even after restarting the native one.
  await mkdir(dirname(journal), { recursive: true, mode: 0o700 });
  await writeFile(journal, sample, { flag: 'wx', mode: 0o600 });
  await phase(native, async call => {
    assert.deepEqual((await call('mijia_graph_draft_status', { draftId: second })).nodeIds, ['c', 'd']);
  });
  await assert.rejects(phase(legacy, async () => assert.fail('unexpected legacy process')), /pending native/);
  assert.deepEqual(await readFile(journal), sample);
  assert.equal(active, null);
  console.log('PASS: one writer, legacy -> native -> legacy -> native, pending rollback blocked');
} finally {
  if (!active) await rm(root, { recursive: true, force: true });
}
