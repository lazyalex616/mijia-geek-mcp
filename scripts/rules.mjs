#!/usr/bin/env node
/**
 * 规则文件同步命令行（客户端）
 *
 * MCP 服务可能运行在私有服务器上，读不到本机文件。本脚本在本机运行，
 * 通过 Streamable HTTP 调用 MCP 工具，把规则拉成文本文件，或把改好的文件推回网关。
 * Agent 用普通的文件编辑只改需要的几行，再执行一次 push，避免在对话里来回传整张规则。
 *
 * 环境变量：
 *   OH_MY_SAGE_URL    MCP 地址，例如 http://127.0.0.1:3790/mcp
 *   OH_MY_SAGE_TOKEN  Bearer token（服务端设置了 MCP_AUTH_TOKEN 时必填）
 *
 * 用法：
 *   node scripts/rules.mjs pull [规则ID...] [--dir rules]   拉取规则（缺省为全部）；本地正文与网关不同时不覆盖
 *   node scripts/rules.mjs push <文件...> [--dry-run]       推送修改；--dry-run 只预览差异
 *   node scripts/rules.mjs status [--dir rules]              对比本地文件与网关是否一致
 *   node scripts/rules.mjs call <工具名> [JSON参数]          直接调用 MCP 工具（mijia_auth、mijia_disconnect 除外）
 */

import { randomUUID } from 'node:crypto';
import { link, lstat, open, readFile, rename, unlink, mkdir, readdir } from 'node:fs/promises';
import { join, resolve } from "node:path";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StreamableHTTPClientTransport } from "@modelcontextprotocol/sdk/client/streamableHttp.js";
import { checkPreview, formatRuleFile, listedRuleIds, parseRuleFile, pulledRuleFile, requireCallable, requireRevision, validFileId, validHash } from './rule-file.mjs';

function fail(message) {
  throw new Error(message);
}

function parseArgs(argv) {
  const positional = [];
  const flags = {};
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--dir") {
      if (!argv[i + 1] || argv[i + 1].startsWith('--')) fail('--dir 需要目录');
      flags.dir = argv[++i];
    }
    else if (arg === "--dry-run") flags.dryRun = true;
    else if (arg.startsWith('--')) fail(`未知选项：${arg}`);
    else positional.push(arg);
  }
  return { positional, flags };
}

async function connect() {
  const url = process.env.OH_MY_SAGE_URL;
  if (!url) fail("请设置 OH_MY_SAGE_URL，例如 http://127.0.0.1:3790/mcp");
  const token = process.env.OH_MY_SAGE_TOKEN;
  const transport = new StreamableHTTPClientTransport(new URL(url), {
    requestInit: { redirect: 'error', ...(token ? { headers: { Authorization: `Bearer ${token}` } } : {}) },
  });
  const client = new Client({ name: "mijia-geek-rules", version: "1.0.0" });
  await client.connect(transport);
  return client;
}

/** 调用工具并返回结构化结果；工具报错时直接退出 */
async function callTool(client, name, args) {
  requireRevision(name, args);
  const result = await client.callTool({ name, arguments: args });
  const text = (result.content || []).map((item) => item.text || "").join("\n");
  if (result.isError) fail(text);
  if (result.structuredContent) return result.structuredContent;
  try {
    return JSON.parse(text);
  } catch {
    return { text };
  }
}

async function readRule(file, optional = false) {
  const info = await lstat(file).catch((error) => {
    if (optional && error.code === 'ENOENT') return null;
    throw error;
  });
  if (!info) return undefined;
  if (!info.isFile() || info.size > 8 * 1024 * 1024) fail(`${file} 需要是 8 MiB 以内的普通文件`);
  return new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(await readFile(file));
}

async function saveRule(file, before, content) {
  if (content === before) {
    if (await readRule(file) !== before) fail(`${file} 在请求期间被修改，已保留本地文件`);
    return;
  }
  const temp = `${file}.${randomUUID()}.tmp`;
  const output = await open(temp, 'wx', 0o600);
  try {
    try {
      await output.writeFile(content);
      await output.sync();
    } finally { await output.close(); }
    if (before === undefined) await link(temp, file);
    else {
      if (await readRule(file) !== before) fail(`${file} 在请求期间被修改，未覆盖本地文件，请先核对网关状态`);
      await rename(temp, file);
    }
  } finally {
    await unlink(temp).catch((error) => { if (error.code !== 'ENOENT') throw error; });
  }
}

async function pull(client, ids, dir) {
  await mkdir(dir, { recursive: true, mode: 0o700 });
  let targets = ids;
  if (targets.length === 0) {
    const list = await callTool(client, "mijia_get_graphs", { response_format: "json" });
    targets = listedRuleIds(list);
  }
  for (const id of targets) {
    if (!validFileId(id)) fail('规则 ID 不适合作为文件名');
    const file = join(dir, `${id}.rule`);
    const before = await readRule(file, true);
    const previous = before === undefined ? { id } : parseRuleFile(before, file);
    if (previous.id !== id) fail(`${file} 的规则 ID 不一致，未覆盖本地文件`);
    const data = await callTool(client, "mijia_get_graph", { id, format: "text" });
    await saveRule(file, before, pulledRuleFile(data, previous, file));
    console.log(`拉取 ${id} ${data.name}（${data.nodeCount} 个节点）`);
  }
}

async function push(client, files, dryRun) {
  for (const file of files) {
    const content = await readRule(file);
    const previous = parseRuleFile(content, file);
    const { id, baseHash, baseLayoutHash, text } = previous;
    const data = await callTool(client, "mijia_put_graph_text", { id, baseHash, baseLayoutHash, text, dryRun: Boolean(dryRun) });
    if (dryRun) checkPreview(data, previous);
    console.log(`${file}: ${data.message}`);
    if (data.added?.length) console.log(`  新增: ${data.added.join(", ")}`);
    if (data.changed?.length) console.log(`  修改: ${data.changed.join(", ")}`);
    if (data.removed?.length) console.log(`  删除: ${data.removed.join(", ")}`);
    if (data.noteChanged) console.log("  备注已更新");
    for (const warning of data.warnings ?? []) console.warn(`${file}: ${warning}`);
    if (data.truncated) fail(`${file}: 回执已截断，本地文件未覆盖，请先核对状态，不要重复提交`);
    if (!dryRun) {
      try { await saveRule(file, content, formatRuleFile(data, previous)); }
      catch (error) { fail(`${file}: 网关已返回结果，本地文件更新失败，请先核对状态，不要重复提交：${error.message}`); }
    }
  }
}

async function status(client, dir) {
  const files = (await readdir(dir)).filter((name) => name.endsWith(".rule"));
  for (const name of files) {
    const content = await readRule(join(dir, name));
    const { id, baseHash, baseLayoutHash } = parseRuleFile(content, name);
    const data = await callTool(client, "mijia_get_graph", baseLayoutHash ? { id, detail: 'summary' } : { id, ifNoneMatch: baseHash });
    if (data.id !== id || (data.graphId !== undefined && data.graphId !== id) || data.truncated || !validHash(data.hash)
      || ((baseLayoutHash || data.layoutHash !== undefined) && !validHash(data.layoutHash))) fail(`${name} 的版本回执不完整`);
    const same = data.hash === baseHash && (!baseLayoutHash || data.layoutHash === baseLayoutHash);
    console.log(`${same ? "网关版本未变" : "网关已变化"}  ${name}`);
  }
}

async function main() {
  const [command, ...rest] = process.argv.slice(2);
  const { positional, flags } = parseArgs(rest);
  if (flags.dryRun && command !== 'push') fail('--dry-run 只适用于 push');
  const dir = resolve(flags.dir || "rules");
  if (!command) fail("用法见文件头注释：pull | push | status | call");
  // 连接前拒绝，不把登录码或断开请求发给服务端
  if (command === "call" && positional[0]) requireCallable(positional[0]);
  const client = await connect();
  try {
    if (command === "pull") await pull(client, positional, dir);
    else if (command === "push") {
      if (positional.length === 0) fail("push 需要至少一个 .rule 文件");
      await push(client, positional, flags.dryRun);
    } else if (command === "status") await status(client, dir);
    else if (command === "call") {
      const [name, json] = positional;
      if (!name) fail("call 需要工具名");
      const args = json ? JSON.parse(json) : {};
      requireRevision(name, args);
      const result = await client.callTool({ name, arguments: args });
      process.stdout.write(`${(result.content || []).map((item) => item.text || "").join("\n")}\n`);
      if (result.isError) process.exitCode = 1;
    } else fail(`未知命令 ${command}`);
  } finally {
    await client.close();
  }
}

main().catch((error) => {
  console.error(error instanceof Error ? error.message : String(error));
  process.exitCode = 1;
});
