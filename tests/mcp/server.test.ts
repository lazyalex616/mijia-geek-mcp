import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { type TestContext } from 'node:test';
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { InMemoryTransport } from '@modelcontextprotocol/sdk/inMemory.js';
import type { GatewayClient } from '../../src/core/gateway/client';
import type { GatewayConnectOptions, GatewayManager } from '../../src/core/gateway/manager';
import { createServer } from '../../src/mcp/server';
import { GraphDraftStore } from '../../src/mcp/tools/graphDraft';
import { MAX_STRUCTURED_BYTES } from '../../src/mcp/utils';

// 内存传输仍会初始化草稿存储。每个用例使用独立目录，避免读取或清理用户的草稿。
function isolatedServer(t: TestContext, manager: GatewayManager) {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'mijia-geek-server-'));
    const drafts = new GraphDraftStore(path.join(directory, 'drafts.json'));
    t.after(() => {
        drafts.close();
        fs.rmSync(directory, { recursive: true, force: true });
    });
    return createServer({ gatewayUrl: 'http://gw.example' }, manager, drafts);
}

/** 只记录登录参数的替身管理器，不连接真实网关 */
function recordingManager(): GatewayManager & { calls: Array<{ url?: string; options?: GatewayConnectOptions }> } {
    return {
        calls: [],
        gateway: null,
        isConnected() { return false; },
        async connect(_passcode: string, url?: string, options?: GatewayConnectOptions) { this.calls.push({ url, options }); },
        async disconnect() { /* 无操作 */ },
        ensureConnected() { throw new Error('网关未连接'); },
    };
}

test('createServer 的 userConfig.gatewayUrl 传给 mijia_auth，且 reconnect 缺省时带 skipIfConnected', async (t) => {
    const saved = process.env.GATEWAY_URL;
    delete process.env.GATEWAY_URL;
    const manager = recordingManager();
    const server = isolatedServer(t, manager);
    const client = new Client({ name: 'server-test', version: '0.0.0' });
    const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
    try {
        await Promise.all([server.connect(serverTransport), client.connect(clientTransport)]);
        const result = await client.callTool({ name: 'mijia_auth', arguments: { passcode: '123456' } });
        assert.notEqual(result.isError, true, JSON.stringify(result));
        assert.deepEqual(manager.calls, [{ url: 'http://gw.example', options: { skipIfConnected: true } }]);

        manager.connect = async () => 'skipped' as const;
        const skipped = await client.callTool({ name: 'mijia_auth', arguments: { passcode: '123456', gateway_url: 'http://other.example' } });
        assert.equal(skipped.isError, true);
        assert.match(JSON.stringify(skipped.content), /排队期间网关已连接/);
        assert.doesNotMatch(JSON.stringify(skipped), /other\.example|123456/);

        // mijia_call_api 的 timeout 上限 120000 毫秒
        const tooLong = await client.callTool({ name: 'mijia_call_api', arguments: { method: 'getDevList', timeout: 120001 } });
        assert.equal(tooLong.isError, true);
        assert.match(JSON.stringify(tooLong.content), /120000/);
    } finally {
        await client.close();
        await server.close();
        if (saved !== undefined) process.env.GATEWAY_URL = saved;
    }
});

/** 递归找出没有 items 的数组参数（Gemini 会拒绝整个请求） */
function arraysWithoutItems(schema: unknown, path: string, out: string[]): void {
    if (Array.isArray(schema)) {
        schema.forEach((item, index) => arraysWithoutItems(item, `${path}[${index}]`, out));
        return;
    }
    if (!schema || typeof schema !== 'object') return;
    const record = schema as Record<string, unknown>;
    const types = Array.isArray(record.type) ? record.type : [record.type];
    if (types.includes('array') && record.items === undefined) out.push(path);
    for (const [key, value] of Object.entries(record)) arraysWithoutItems(value, `${path}.${key}`, out);
}

test('the MCP catalog describes structured results and all array items', async (t) => {
    const server = isolatedServer(t, recordingManager());
    const client = new Client({ name: 'schema-test', version: '0.0.0' });
    const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
    try {
        await Promise.all([server.connect(serverTransport), client.connect(clientTransport)]);
        const { tools } = await client.listTools();
        assert.equal(tools.length, 32);
        assert.equal(client.getServerVersion()?.name, 'mijia-geek');
        assert.match(client.getInstructions() ?? '', /mijia_status/);
        const missing: string[] = [];
        for (const tool of tools) {
            arraysWithoutItems(tool.inputSchema, `${tool.name}.input`, missing);
            if (['mijia_patch_graph', 'mijia_put_graph_text', 'mijia_update_graph', 'mijia_toggle_graph', 'mijia_delete_graph'].includes(tool.name)) {
                assert.ok(tool.inputSchema.required?.includes('baseHash'), tool.name);
                for (const baseHash of [undefined, '', 'bad', '0123456789abcdef0']) {
                    const rejected = await client.callTool({ name: tool.name, arguments: { id: 'demo', baseHash, enable: true, text: 'a onLoad' } });
                    assert.equal(rejected.isError, true, tool.name);
                    assert.match(JSON.stringify(rejected.content), /baseHash/);
                }
            }
            assert.equal(tool.outputSchema?.type, 'object', tool.name);
            assert.ok(Object.keys(tool.outputSchema?.properties ?? {}).length > 0, tool.name);
            arraysWithoutItems(tool.outputSchema, `${tool.name}.output`, missing);
        }
        assert.deepEqual(missing, []);
    } finally {
        await client.close();
        await server.close();
    }
});

test('a client can chain list, detail and conditional reads without parsing display text', async (t) => {
    const manager = recordingManager();
    manager.ensureConnected = () => {};
    manager.isConnected = () => true;
    manager.gateway = {
        async callApi(method: string) {
            if (method === 'getGraphList') return [{ id: 'demo', enable: true, userData: { name: 'Morning' } }];
            if (method === 'getGraph') return { id: 'demo', nodes: [] };
            if (method === 'getDevList') return { devList: {} };
            if (method === 'getLog') return 'x'.repeat(MAX_STRUCTURED_BYTES);
            throw new Error(`Unexpected method: ${method}`);
        },
    } as unknown as GatewayClient;
    const server = isolatedServer(t, manager);
    const client = new Client({ name: 'structured-test', version: '0.0.0' });
    const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
    try {
        await Promise.all([server.connect(serverTransport), client.connect(clientTransport)]);
        // The SDK caches output validators on tools/list and checks each subsequent call.
        await client.listTools();
        const call = async (name: string, args: Record<string, unknown> = {}) => {
            const result = await client.callTool({ name, arguments: args });
            assert.notEqual(result.isError, true, `${name}: ${JSON.stringify(result.content).slice(0, 300)}`);
            assert.ok(result.structuredContent, name);
            return result.structuredContent as Record<string, unknown>;
        };
        const list = await call('mijia_get_graphs');
        assert.deepEqual(list, await call('mijia_get_graphs', { response_format: 'json' }));
        const [{ id }] = list.graphs as Array<{ id: string }>;
        const { hash, layoutHash } = await call('mijia_get_graph', { id });
        assert.equal(typeof hash, 'string');
        assert.equal(typeof layoutHash, 'string');
        assert.deepEqual(await call('mijia_get_graph', { id, ifNoneMatch: hash }), { id, hash, unchanged: true });
        assert.equal(typeof (await call('mijia_get_graph', { id, format: 'text' })).text, 'string');
        assert.deepEqual((await call('mijia_get_graph', { id, node_ids: ['missing'] })).missingIds, ['missing']);
        assert.ok((await call('mijia_get_graph', { id, detail: 'full' })).graph);
        const invalid = await call('mijia_validate_graph', { graph: { id, nodes: [{ id: 2 }, {}] } });
        assert.equal(invalid.valid, false);
        assert.ok(Array.isArray(invalid.errors) && invalid.errors.length > 0);
        assert.ok(invalid.errors.some(issue => issue.nodeId === '2'));
        assert.ok(invalid.errors.some(issue => issue.nodeId === '(empty)'));
        for (const name of ['mijia_validate_graph', 'mijia_validate_graph_capabilities']) {
            const ambiguous = await client.callTool({ name, arguments: { id, graph: { id, nodes: [] } } });
            assert.equal(ambiguous.isError, true);
        }
        for (const input of [{ nodes: [] }, { text: '# no nodes' }]) {
            const empty = await client.callTool({ name: 'mijia_create_graph', arguments: { name: 'Empty', ...input } });
            assert.equal(empty.isError, true);
            assert.match(JSON.stringify(empty.content), /至少需要一个节点/);
        }
        const tooBig = await client.callTool({ name: 'mijia_call_api', arguments: { method: 'getLog' } });
        assert.equal(tooBig.isError, true);
        assert.equal(tooBig.structuredContent, undefined);
        assert.match(JSON.stringify(tooBig.content), /1000000.*params/);
    } finally {
        await client.close();
        await server.close();
    }
});
