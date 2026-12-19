// Smoke test for the packed oh-my-sage-mcp: stdio handshake + tool list, then HTTP /healthz + MCP initialize.
// Runs against the installed package in the current directory; never connects to a gateway.
import { spawn } from 'node:child_process';
import { createRequire } from 'node:module';
import { createInterface } from 'node:readline';
import path from 'node:path';

const require = createRequire(path.join(process.cwd(), 'x.js'));
const entry = require.resolve('oh-my-sage-mcp/dist/mcp/mcp/cli.js');
const fail = (msg) => { throw new Error(`FAIL: ${msg}`); };
const env = { ...process.env, MCP_TRANSPORT: 'stdio', MCP_HTTP_HOST: '127.0.0.1', MCP_HTTP_PORT: '0', MCP_AUTH_TOKEN: '', GATEWAY_URL: '' };

function checkServerInfo(info, transport) {
  if (info?.name !== 'mijia-geek') fail(transport + ' server name mismatch');
  if (info.version !== process.argv[2]) fail(transport + ' version mismatch');
}

// ---------- stdio ----------
const child = spawn(process.execPath, [entry], { env, stdio: ['pipe', 'pipe', 'inherit'] });
process.once('exit', () => child.kill());
child.stdout.setEncoding('utf8');
let buf = '';
const pending = new Map();
child.stdout.on('data', (d) => {
  buf += d;
  let i;
  while ((i = buf.indexOf('\n')) >= 0) {
    const line = buf.slice(0, i); buf = buf.slice(i + 1);
    if (!line.trim()) continue;
    const msg = JSON.parse(line);
    pending.get(msg.id)?.(msg);
  }
});
const rpc = (id, method, params) => new Promise((resolve, reject) => {
  const timer = setTimeout(() => { pending.delete(id); reject(new Error('timeout ' + method)); }, 15000);
  timer.unref();
  pending.set(id, (msg) => { clearTimeout(timer); pending.delete(id); resolve(msg); });
  child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
});
const init = await rpc(1, 'initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'smoke', version: '0' } });
child.stdin.write(JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized' }) + '\n');
const tools = await rpc(2, 'tools/list', {});
const status = await rpc(3, 'tools/call', { name: 'mijia_status', arguments: {} });
child.kill();
const names = tools.result.tools.map((t) => t.name);
console.log('stdio server', init.result.serverInfo, 'tools', names.length);
checkServerInfo(init.result.serverInfo, 'stdio');
if (names.length !== 32 || new Set(names).size !== 32) fail('expected 32 distinct tools');
if (!tools.result.tools.every(tool => tool.outputSchema?.type === 'object')) fail('missing output schema');
if (status.result?.structuredContent?.connected !== false) fail('expected disconnected structured status');
console.log('mijia_status', JSON.stringify(status.result.content?.[0]?.text ?? status.result).slice(0, 120));

// ---------- http ----------
const srv = spawn(process.execPath, [entry, '--http'], { env, stdio: ['ignore', 'ignore', 'pipe'] });
const stderr = createInterface({ input: srv.stderr });
const timeout = setTimeout(() => srv.kill(), 15_000);
try {
  let url;
  for await (const line of stderr) {
    url = /running on (http:\/\/127\.0\.0\.1:\d+\/mcp)$/.exec(line)?.[1];
    if (url) break;
  }
  if (!url) fail('server did not announce a local endpoint');
  const health = await fetch(new URL('/healthz', url), { signal: AbortSignal.timeout(5000) });
  const state = await health.json();
  if (!health.ok || !state.ok || state.connected !== false) fail('healthz');
  const r = await fetch(url, {
    method: 'POST', signal: AbortSignal.timeout(5000),
    headers: { 'content-type': 'application/json', accept: 'application/json, text/event-stream' },
    body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'initialize', params: { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'smoke', version: '0' } } }),
  });
  const body = await r.text();
  if (!r.ok || !r.headers.get('mcp-session-id')) fail('http initialize ' + r.status);
  // SDK 的 SSE 流每条 data 行承载一个 JSON 对象，也兼容直接返回 JSON 的传输。
  const messages = r.headers.get('content-type')?.startsWith('text/event-stream')
    ? body.split(/\r?\n/).filter(line => line.startsWith('data:')).map(line => line.slice(5).trim()).filter(Boolean)
    : [body];
  const reply = messages.map(line => JSON.parse(line)).find(msg => msg.id === 1);
  checkServerInfo(reply?.result?.serverInfo, 'http');
  console.log('http initialize', r.status, 'session yes');
} finally {
  clearTimeout(timeout);
  stderr.close();
  srv.kill();
}
console.log('ALL OK');
