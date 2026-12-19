import assert from 'node:assert/strict';
import test from 'node:test';
import { GatewayRejection, type GatewayClient } from '../../src/core/gateway/client';
import { graphHash } from '../../src/core/tools/graphHash';
import type { GraphNode } from '../../src/core/types/graph';
import { patchGraphV2 } from '../../src/core/tools/graphText';

// ==================== 替身网关 ====================

interface FakeOptions {
    /** 读取这些作用域的变量表时抛错 */
    failScopes?: string[];
    /** 已存在的变量（按作用域） */
    vars?: Record<string, Record<string, { type: string }>>;
    /** createVar 对这些 ID 抛出的错误 */
    createErrors?: Record<string, string>;
    scopes?: string[];
}

function fakeGateway(nodes: GraphNode[], options: FakeOptions = {}) {
    const calls: Array<{ method: string; params: any }> = [];
    const vars: Record<string, Record<string, { type: string; value?: unknown; userData?: unknown }>> = options.vars || {};
    const gateway = {
        async callApi(method: string, params: any): Promise<unknown> {
            calls.push({ method, params });
            if (method === 'getGraph') return { id: '100', nodes: structuredClone(nodes), cfg: { id: '100', enable: true, uiType: 'graph', userData: { name: 'R', lastUpdateTime: 0, transform: { x: 0, y: 0, scale: 1, rotate: 0 } } } };
            if (method === 'getGraphList') return [{ id: '100', enable: true, userData: { name: 'R' } }];
            if (method === 'getDevList') return { devList: {} };
            if (method === 'getVarScopeList') return options.scopes ?? ['global', 'R100'];
            if (method === 'getVarList') {
                if (options.failScopes?.includes(params.scope)) throw new Error('API call timeout: getVarList');
                return vars[params.scope] || {};
            }
            if (method === 'createVar') {
                const failure = options.createErrors?.[params.id];
                if (failure) throw failure.includes('timeout') ? new Error(failure) : new GatewayRejection(failure);
                vars[params.scope] = vars[params.scope] || {};
                vars[params.scope][params.id] = { type: params.type, value: params.value, userData: params.userData };
                return undefined;
            }
            if (method === 'deleteVar' || method === 'setGraph') return undefined;
            throw new Error(`意外的方法 ${method}`);
        },
    } as unknown as GatewayClient;
    return { gateway, calls };
}

const base = (): GraphNode[] => [
    { id: 'start', type: 'onLoad', cfg: { name: 'onLoad', version: 1, pos: { x: 0, y: 0 } }, props: {}, inputs: {}, outputs: { output: [] } },
    { id: 'd1', type: 'delay', cfg: { name: 'delay', version: 1, unit: 's', value: 1, pos: { x: 400, y: 0 } }, props: { timeout: 1000 }, inputs: { input: null }, outputs: { output: [] } },
];

// ==================== 变量作用域读取失败 ====================

const baseHash = graphHash(base());

test('patchGraphV2 读不到 global / homeMode 变量表时报错，不创建也不删除任何变量', async () => {
    const { gateway, calls } = fakeGateway(base(), { failScopes: ['global', 'homeMode'] });
    const result = await patchGraphV2(gateway, '100', {
        baseHash,
        add: 'var $g number 0\nvar $homeMode.h number 0\nvar $R.r number 0\nx onLoad',
    });
    assert.equal(result.success, false);
    assert.match('error' in result ? result.error : '', /读取变量作用域 (global|homeMode) 失败/);
    assert.equal(calls.some((call) => call.method === 'createVar'), false);
    assert.equal(calls.some((call) => call.method === 'deleteVar'), false);
    assert.equal(calls.some((call) => call.method === 'setGraph'), false);
});

test('an unreadable existing local scope cannot authorize creation', async () => {
    const { gateway, calls } = fakeGateway(base(), { failScopes: ['R100'] });
    const result = await patchGraphV2(gateway, '100', { baseHash, add: 'var $R.old number 0\nx onLoad' });
    assert.match(result.success ? '' : result.error, /读取变量作用域 R100 失败/);
    assert.ok(!calls.some(({ method }) => ['createVar', 'deleteVar', 'setGraph'].includes(method)));
});

test('a definite rejection only compensates an acknowledged and still unreferenced creation', async () => {
    const { gateway, calls } = fakeGateway(base(), {
        createErrors: { old: '变量已存在' },
    });
    const result = await patchGraphV2(gateway, '100', { baseHash, add: 'var $R.old number 0\nvar $R.fresh number 0\nx onLoad' });
    assert.equal(result.success, false);
    const deleted = calls.filter((call) => call.method === 'deleteVar').map((call) => call.params.id);
    assert.deepEqual(deleted, ['fresh']);
});

test('an unknown variable outcome prevents cleanup even when another creation was rejected', async () => {
    const { gateway, calls } = fakeGateway(base(), {
        createErrors: { slow: 'API call timeout: createVar', bad: '参数错误' },
    });
    const result = await patchGraphV2(gateway, '100', { baseHash, add: 'var $R.slow number 0\nvar $R.bad number 0\nvar $R.ok number 0\nx onLoad' });
    assert.equal(result.success, false);
    const deleted = calls.filter((call) => call.method === 'deleteVar').map((call) => call.params.id);
    assert.deepEqual(deleted, []);
    assert.equal(result.outcome, 'unknown');
    assert.match(result.error, /R100\/slow.*状态未知.*R100\/ok/);
    const blocked = await patchGraphV2(gateway, '100', { baseHash, name: 'Blocked' });
    assert.equal(!blocked.success && blocked.outcome, 'unknown');
    assert.ok(!calls.some(({ method }) => method === 'setGraph'));
});

// ==================== 变量声明去重 ====================

test('patchGraphV2 variables 与 add 里重复声明同一变量只创建一次', async () => {
    const { gateway, calls } = fakeGateway(base());
    const result = await patchGraphV2(gateway, '100', {
        baseHash,
        add: 'var $R.x number 0\nx onLoad',
        variables: [{ id: 'x', scope: 'rule', type: 'number', value: 0 }],
    });
    assert.equal(result.success, true, JSON.stringify(result));
    assert.equal(calls.filter((call) => call.method === 'createVar').length, 1);
});

test('patchGraphV2 重复声明同一变量但类型冲突时报错且不写入', async () => {
    const { gateway, calls } = fakeGateway(base());
    const result = await patchGraphV2(gateway, '100', {
        baseHash,
        add: 'var $R.x number 0\nx onLoad',
        variables: [{ id: 'x', scope: 'rule', type: 'string', value: '' }],
    });
    assert.equal(result.success, false);
    assert.match('error' in result ? result.error : '', /R100\/x 声明了两次且类型不一致/);
    assert.equal(calls.some((call) => call.method === 'createVar' || call.method === 'setGraph'), false);
});

test('变量类型相同但初值或显示名称不同时也要拒绝重复声明', async () => {
    for (const add of ['var $R.x number 1', 'var $R.x number 0 "other"']) {
        const { gateway, calls } = fakeGateway(base());
        const result = await patchGraphV2(gateway, '100', {
            baseHash, add, variables: [{ id: 'x', scope: 'rule', type: 'number', value: 0 }],
        });
        assert.match(result.success ? '' : result.error, /R100\/x 声明了两次/);
        assert.ok(calls.every(({ method }) => method.startsWith('get')));
    }
});

// ==================== 批量文本里的连线 ====================

test('patchGraphV2 add 的字符串里含 -> 时按词法切分，不误删字符串内容', async () => {
    const { gateway } = fakeGateway(base(), { vars: { R100: { x: { type: 'string' } } } });
    const result = await patchGraphV2(gateway, '100', { baseHash, add: 's1 sset $R.x = "a -> b"', dryRun: true });
    assert.equal(result.success, true, JSON.stringify(result));
    assert.deepEqual(result.success && result.data!.added, ['s1']);
    assert.match(result.success ? result.data!.diff : '', /^s1 sset \$R\.x = "a -> b"$/m);
});

test('patchGraphV2 add 可连到已有节点，备注块里的 -> 原样保留', async () => {
    const { gateway } = fakeGateway(base());
    const result = await patchGraphV2(gateway, '100', { baseHash, add: 'w delay 1s -> d1\n<<< n2\n- a -> b\n>>>', dryRun: true });
    assert.equal(result.success, true, JSON.stringify(result));
    assert.deepEqual(result.success && result.data!.added.sort(), ['n2', 'w']);
});
