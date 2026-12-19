import assert from 'node:assert/strict';
import test from 'node:test';
import { GatewayRejection, type GatewayClient } from '../../src/core/gateway/client';
import type { Graph, GraphNode } from '../../src/core/types/graph';
import { graphHash } from '../../src/core/tools/graphHash';
import { createGraph, deleteGraph, getGraph, toggleGraph, updateGraph } from '../../src/core/tools/graph';

test('规则详情缺少 cfg 时使用列表元数据补齐', async () => {
    const gateway = {
        async callApi(method: string): Promise<unknown> {
            if (method === 'getGraph') return { id: '123', nodes: [] };
            if (method === 'getGraphList') return [{
                id: '123',
                enable: true,
                userData: {
                    name: '补齐规则',
                    lastUpdateTime: 42,
                    transform: { x: 1, y: 2, scale: 1, rotate: 0 },
                },
            }];
            throw new Error(`意外的方法 ${method}`);
        },
    } as unknown as GatewayClient;

    const result = await getGraph(gateway, '123');

    assert.equal(result.success, true);
    assert.equal(result.success ? result.data?.cfg.enable : false, true);
    assert.equal(result.success ? result.data?.cfg.userData.name : '', '补齐规则');
});

test('an incomplete read cannot overwrite metadata or turn an update into a create', async () => {
    for (const list of [null, [], [{ id: '1' }], 'timeout']) {
        const calls: string[] = [];
        const gateway = { async callApi(method: string) {
            calls.push(method);
            if (method === 'getGraph') return { id: '1', nodes: [] };
            if (list === 'timeout') throw new Error('timeout');
            return list;
        } } as unknown as GatewayClient;
        assert.equal((await updateGraph(gateway, '1', { baseHash: graphHash([]), name: 'new' })).success, false);
        assert.ok(!calls.includes('setGraph'));
    }
});

test('a conflicting list transform blocks a save even when the title and nodes still match', async () => {
    const calls: string[] = [];
    const gateway = { async callApi(method: string) {
        calls.push(method);
        const cfg = { id: '1', enable: true, userData: { name: 'Example', transform: { x: method === 'getGraph' ? 0 : 1 } } };
        return method === 'getGraphList' ? [cfg] : { id: '1', nodes: [], cfg };
    } } as unknown as GatewayClient;
    assert.equal((await updateGraph(gateway, '1', { baseHash: graphHash([]), name: 'New title' })).success, false);
    assert.ok(!calls.includes('setGraph'));
});

test('a newly occupied creation ID is rejected before the placeholder save', async () => {
    const calls: string[] = [];
    const id = '1000000000001';
    const gateway = { async callApi(method: string) {
        calls.push(method);
        if (method === 'getGraphList') return calls.filter((m) => m === method).length === 1 ? [] : [{ id }];
        if (method === 'getVarScopeList') return [];
        return undefined;
    } } as unknown as GatewayClient;
    const result = await createGraph(gateway, {
        graphId: id, name: 'Collision', variables: [{ id: 'x', type: 'number', value: 0 }],
        nodes: [{ id: 'a', type: 'onLoad', cfg: {}, props: {}, inputs: {}, outputs: { output: [] } }],
    });
    assert.equal(result.success, false);
    assert.ok(calls.every((method) => method.startsWith('get')));
});

test('a foreign reference to a local variable blocks deletion before any write', async () => {
    const calls: string[] = [];
    const gateway = { async callApi(method: string, params: { id?: string }) {
        calls.push(method);
        if (method === 'getGraphList') return [{ id: '1', enable: true }, { id: '2', enable: false }];
        if (method === 'getGraph') return { id: params.id, nodes: params.id === '1' ? [] : [
            { id: 'card', type: 'onLoad', props: { future: [{ id: 'shared', scope: 'R1' }] } },
        ] };
        if (method === 'getVarScopeList') return ['R1'];
        if (method === 'getVarList') return { shared: { type: 'number' } };
        return undefined;
    } } as unknown as GatewayClient;
    const result = await deleteGraph(gateway, '1', { baseHash: graphHash([]) });
    assert.match(result.success ? '' : result.error, /R1\/shared.*2/);
    assert.ok(calls.every((method) => method.startsWith('get')));
});

test('a setup shell without cfg can only be resumed if listed as disabled', async () => {
    for (const enable of [false, true, undefined]) {
        const writes: string[] = [];
        const gateway = { async callApi(method: string) {
            if (method === 'getGraphList') return [{ id: '1234567890123', enable, userData: { name: 'Recovered' } }];
            if (method === 'getVarScopeList') return [];
            if (method === 'getGraph') return { id: '1234567890123', nodes: [{ id: 'setup', type: 'onLoad', cfg: { name: 'onLoad' }, props: {}, inputs: {}, outputs: { output: [] } }] };
            writes.push(method);
            return undefined;
        } } as unknown as GatewayClient;
        const result = await createGraph(gateway, { graphId: '1234567890123', name: 'Recovered',
            nodes: [{ id: 'start', type: 'onLoad', cfg: {}, props: {}, inputs: {}, outputs: { output: [] } }] });
        assert.equal(result.success, enable === false);
        assert.deepEqual(writes, enable === false ? ['setGraph'] : []);
    }
});

test('创建规则时拒绝未登记变量且不调用 setGraph', async () => {
    const calls: string[] = [];
    const gateway = {
        async callApi(method: string): Promise<unknown> {
            calls.push(method);
            if (method === 'getGraphList') return [];
            if (method === 'getVarScopeList') return { scopes: [] };
            if (method === 'getVarList') return {};
            throw new Error(`意外的方法 ${method}`);
        },
    } as unknown as GatewayClient;

    const result = await createGraph(gateway, {
        name: 'Variable Guard',
        enable: false,
        nodes: [{
            id: 'set1',
            type: 'varSetNumber',
            cfg: { name: 'varSetNumber', version: 1 },
            props: { id: 'missing', scope: 'global', elements: [{ type: 'const', value: '1' }] },
            inputs: { input: null },
            outputs: { output: [] },
        }],
    });

    assert.equal(result.success, false);
    assert.match('error' in result ? result.error : '', /变量 global\/missing 不存在/);
    assert.deepEqual(calls, ['getGraphList', 'getVarScopeList', 'getVarList']);
});

test('创建规则时设备不存在则在任何写入之前拒绝，不建占位规则和变量', async () => {
    const calls: string[] = [];
    const gateway = {
        async callApi(method: string): Promise<unknown> {
            calls.push(method);
            if (method === 'getGraphList') return [];
            if (method === 'getVarScopeList') return { scopes: [] };
            if (method === 'getDevList') return { devList: {} };
            throw new Error(`意外的方法 ${method}`);
        },
    } as unknown as GatewayClient;

    const result = await createGraph(gateway, {
        name: 'Device Guard',
        enable: false,
        variables: [{ id: 'level', type: 'number', value: 0 }],
        nodes: [{
            id: 'on',
            type: 'deviceOutput',
            cfg: { name: 'deviceOutput', version: 1, urn: 'urn:test:lamp' },
            props: { did: 'ghostDevice', siid: 2, piid: 1, value: true },
            inputs: { trigger: null },
            outputs: { output: [] },
        }],
    });

    assert.equal(result.success, false);
    assert.match('error' in result ? result.error : '', /能力校验失败.*ghostDevice/);
    assert.equal(calls.some((method) => method === 'setGraph' || method === 'createVar' || method === 'deleteVar' || method === 'deleteGraph'), false);
});

test('创建规则使用极客版本规则变量兼容的纯数字 ID', async () => {
    let graph: unknown;
    const gateway = {
        async callApi(method: string, input: unknown): Promise<unknown> {
            if (method === 'getGraphList') return [];
            if (method === 'getVarScopeList') return [];
            if (method === 'setGraph') graph = input;
            return undefined;
        },
    } as unknown as GatewayClient;

    const result = await createGraph(gateway, {
        name: 'Numeric Graph ID',
        enable: false,
        nodes: [{ id: 'start', type: 'onLoad', cfg: {}, props: {}, inputs: {}, outputs: { output: [] } }],
    });

    assert.equal(result.success, true);
    assert.match(result.success ? result.data!.graphId : '', /^\d+$/);
    assert.match((graph as { id: string }).id, /^\d+$/);
});

test('a matching fixed-ID graph returns the original receipt without re-enabling or resaving', async () => {
    const calls: string[] = [];
    let existing: Graph | undefined;
    const gateway = {
        async callApi(method: string, input: Graph): Promise<unknown> {
            calls.push(method);
            if (method === 'getGraphList') return existing ? [existing.cfg] : [];
            if (method === 'getVarScopeList') return { scopes: [] };
            if (method === 'getGraph') return existing;
            if (method === 'setGraph') { existing = input; return undefined; }
            throw new Error(`意外的方法 ${method}`);
        },
    } as unknown as GatewayClient;

    const input = {
        graphId: '1234567890123',
        name: 'Idempotent Graph',
        nodes: [{ id: 'start', type: 'onLoad', cfg: {}, props: {}, inputs: {}, outputs: { output: [] } }],
    };
    assert.equal((await createGraph(gateway, input)).success, true);
    const result = await createGraph(gateway, { ...input, confirmOnly: true });

    assert.equal(result.success, true);
    assert.equal(result.success ? result.data?.graphId : '', '1234567890123');
    assert.equal((await createGraph(gateway, { ...input, enable: false })).success, false);
    assert.equal(calls.filter((method) => method === 'setGraph').length, 1);
});

test('固定规则 ID 遇到 setup 外壳时补齐变量并写入正式图', async () => {
    const calls: Array<{ method: string; input: any }> = [];
    const variables: Record<string, { type: string }> = { existing: { type: 'number' } };
    const gateway = {
        async callApi(method: string, input: any): Promise<unknown> {
            calls.push({ method, input });
            if (method === 'getGraphList') return [{ id: '1234567890123', userData: { name: 'Resume Shell' } }];
            if (method === 'getVarScopeList') return { scopes: ['R1234567890123'] };
            if (method === 'getGraph') return { id: '1234567890123', nodes: [{ id: 'setup', type: 'onLoad', cfg: { name: 'onLoad', version: 1 }, props: {}, inputs: {}, outputs: { output: [] } }], cfg: { enable: false } };
            if (method === 'getVarList') return variables;
            if (method === 'createVar') variables[input.id] = { type: input.type };
            return undefined;
        },
    } as unknown as GatewayClient;

    const result = await createGraph(gateway, {
        graphId: '1234567890123',
        name: 'Resume Shell',
        variables: [
            { id: 'existing', type: 'number', value: 0 },
            { id: 'missing', type: 'number', value: 0 },
        ],
        nodes: [{ id: 'start', type: 'onLoad', cfg: {}, props: {}, inputs: {}, outputs: { output: [] } }],
    });

    assert.equal(result.success, true);
    assert.deepEqual(calls.filter((call) => call.method === 'createVar').map((call) => call.input.id), ['missing']);
    assert.equal(calls.filter((call) => call.method === 'setGraph').length, 1);
});

test('恢复 setup 外壳时兼容数组形式变量列表', async () => {
    const created: string[] = [];
    const gateway = {
        async callApi(method: string, input: any): Promise<unknown> {
            if (method === 'getGraphList') return [{ id: '1234567890123', userData: { name: 'Resume Array Variables' } }];
            if (method === 'getVarScopeList') return { scopes: ['R1234567890123'] };
            if (method === 'getGraph') return { id: '1234567890123', nodes: [{ id: 'setup', type: 'onLoad', cfg: { name: 'onLoad', version: 1 }, props: {}, inputs: {}, outputs: { output: [] } }], cfg: { enable: false } };
            if (method === 'getVarList') return [{ id: 'existing', type: 'number' }];
            if (method === 'createVar') created.push(input.id);
            return undefined;
        },
    } as unknown as GatewayClient;

    const result = await createGraph(gateway, {
        graphId: '1234567890123',
        name: 'Resume Array Variables',
        variables: [
            { id: 'existing', type: 'number', value: 0 },
            { id: 'missing', type: 'number', value: 0 },
        ],
        nodes: [{ id: 'start', type: 'onLoad', cfg: {}, props: {}, inputs: {}, outputs: { output: [] } }],
    });

    assert.equal(result.success, true);
    assert.deepEqual(created, ['missing']);
});

test('恢复已有外壳失败时只清理本次补建变量', async () => {
    const deletes: any[] = [];
    let setGraphCalls = 0;
    const vars: Record<string, unknown> = { existing: { type: 'number' }, missing: { type: 'number' } };
    const gateway = {
        async callApi(method: string, input: any): Promise<unknown> {
            if (method === 'getGraphList') return [{ id: '1234567890123', userData: { name: 'Resume Cleanup' } }];
            if (method === 'getVarScopeList') return { scopes: ['R1234567890123'] };
            if (method === 'getGraph') return { id: '1234567890123', nodes: [{ id: 'setup', type: 'onLoad', cfg: { name: 'onLoad', version: 1 }, props: {}, inputs: {}, outputs: { output: [] } }], cfg: { enable: false } };
            if (method === 'getVarList') return vars;
            if (method === 'createVar') vars[input.id] = input;
            if (method === 'setGraph' && ++setGraphCalls === 1) throw new GatewayRejection('最终写图失败');
            if (method === 'deleteVar') deletes.push(input);
            return undefined;
        },
    } as unknown as GatewayClient;

    const result = await createGraph(gateway, {
        graphId: '1234567890123',
        name: 'Resume Cleanup',
        variables: [
            { id: 'existing', type: 'number', value: 0 },
            { id: 'missing', type: 'number', value: 0 },
            { id: 'newvar', type: 'number', value: 0 },
        ],
        nodes: [{ id: 'start', type: 'onLoad', cfg: {}, props: {}, inputs: {}, outputs: { output: [] } }],
    });

    assert.equal(result.success, false);
    assert.deepEqual(deletes, [{ scope: 'R1234567890123', id: 'newvar' }]);
});

test('固定规则 ID 被其他规则占用时拒绝覆盖', async () => {
    const gateway = {
        async callApi(method: string): Promise<unknown> {
            if (method === 'getGraphList') return [{ id: '1234567890123' }];
            if (method === 'getVarScopeList') return { scopes: [] };
            if (method === 'getGraph') return { id: '1234567890123', nodes: [{ id: 'other', type: 'onLoad' }], cfg: { enable: true } };
            return undefined;
        },
    } as unknown as GatewayClient;

    const result = await createGraph(gateway, {
        graphId: '1234567890123',
        name: 'Collision',
        nodes: [{ id: 'start', type: 'onLoad', cfg: {}, props: {}, inputs: {}, outputs: { output: [] } }],
    });

    assert.equal(result.success, false);
    assert.match('error' in result ? result.error : '', /占用/);
});

test('更新规则保留传入的卡片坐标和尺寸', async () => {
    let saved: { nodes: Array<{ cfg: { pos?: unknown } }> } | undefined;
    const gateway = {
        async callApi(method: string, input: unknown): Promise<unknown> {
            if (method === 'getGraph') return { id: '1', nodes: [], cfg: { enable: true } };
            if (method === 'getGraphList') return [{ id: '1', userData: { name: 'Layout' } }];
            if (method === 'setGraph') saved = input as typeof saved;
            return undefined;
        },
    } as unknown as GatewayClient;
    const pos = { x: 321, y: 654, width: 450, height: 206 };

    const result = await updateGraph(gateway, '1', {
        baseHash: graphHash([]),
        nodes: [{ id: 'start', type: 'onLoad', cfg: { pos }, props: {}, inputs: {}, outputs: { output: [] } }],
    });

    assert.equal(result.success, true);
    assert.deepEqual(saved?.nodes[0].cfg.pos, pos);
});

test('更新节点未携带坐标时按节点 ID 继承原坐标', async () => {
    let saved: { nodes: Array<{ cfg: { pos?: unknown } }> } | undefined;
    const pos = { x: 321, y: 654, width: 450, height: 206 };
    const original: GraphNode = { id: 'start', type: 'onLoad', cfg: { pos }, props: {}, inputs: {}, outputs: { output: [] } };
    const gateway = {
        async callApi(method: string, input: unknown): Promise<unknown> {
            if (method === 'getGraph') return { id: '1', nodes: [original], cfg: { enable: false } };
            if (method === 'getGraphList') return [{ id: '1', userData: { name: 'Layout' } }];
            if (method === 'setGraph') saved = input as typeof saved;
            return undefined;
        },
    } as unknown as GatewayClient;

    const result = await updateGraph(gateway, '1', {
        baseHash: graphHash([original]),
        // 节点内容有变化才会写入；未改动的已保存卡片不会被补 cfg.name/version
        nodes: [{ id: 'start', type: 'onLoad', cfg: { name: 'onLoad', version: 1 }, props: {}, inputs: {}, outputs: { output: [] } }],
    });

    assert.equal(result.success, true);
    assert.deepEqual(saved?.nodes[0].cfg.pos, pos);
});

test('更新规则未指定 enable 时保留禁用状态', async () => {
    let saved: { cfg: { enable: boolean } } | undefined;
    const gateway = {
        async callApi(method: string, input: unknown): Promise<unknown> {
            if (method === 'getGraph') return { id: '1', nodes: [], cfg: { enable: false } };
            if (method === 'getGraphList') return [{ id: '1', userData: { name: 'Disabled' } }];
            if (method === 'setGraph') saved = input as typeof saved;
            return undefined;
        },
    } as unknown as GatewayClient;

    const result = await updateGraph(gateway, '1', { baseHash: graphHash([]), name: 'Still Disabled' });

    assert.equal(result.success, true);
    assert.equal(saved?.cfg.enable, false);
});

test('更新旧规则缺少 cfg 时从列表保留启用状态', async () => {
    let saved: { cfg: { enable: boolean } } | undefined;
    const gateway = {
        async callApi(method: string, input: unknown): Promise<unknown> {
            if (method === 'getGraph') return { id: '1', nodes: [] };
            if (method === 'getGraphList') return [{ id: '1', enable: true, userData: { name: 'Legacy' } }];
            if (method === 'setGraph') saved = input as typeof saved;
            return undefined;
        },
    } as unknown as GatewayClient;

    const result = await updateGraph(gateway, '1', { baseHash: graphHash([]), name: 'Still Enabled' });

    assert.equal(result.success, true);
    assert.equal(saved?.cfg.enable, true);
});

test('创建规则一次登记本规则变量并替换 rule 作用域', async () => {
    const calls: Array<{ method: string; input: any }> = [];
    const variables: Record<string, any> = {};
    let shell: Graph | undefined;
    const gateway = {
        async callApi(method: string, input: any): Promise<unknown> {
            calls.push({ method, input });
            if (method === 'getGraphList') return shell ? [shell.cfg] : [];
            if (method === 'getVarScopeList') return [];
            if (method === 'getGraph') return shell;
            if (method === 'setGraph') shell = input;
            if (method === 'createVar') variables[input.id] = { type: input.type, value: input.value, userData: input.userData };
            if (method === 'getVarList') return variables;
            return undefined;
        },
    } as unknown as GatewayClient;

    const result = await createGraph(gateway, {
        name: 'One Call Variables',
        enable: false,
        variables: [{ id: 'result', type: 'number', value: 0, name: 'Result' }],
        nodes: [{
            id: 'calc', type: 'varSetNumber', cfg: {},
            props: { id: 'result', scope: 'rule', elements: [{ type: 'const', value: '1' }] },
            inputs: { input: null }, outputs: { output: [] },
        }],
    });

    assert.equal(result.success, true);
    const graphId = result.success ? result.data!.graphId : '';
    assert.equal(calls.filter((call) => call.method === 'setGraph').length, 2);
    assert.deepEqual(calls.find((call) => call.method === 'createVar')?.input, {
        scope: `R${graphId}`, id: 'result', type: 'number', value: 0, userData: { name: 'Result' },
    });
    const saved = calls.filter((call) => call.method === 'setGraph').at(-1)!.input;
    assert.equal(saved.nodes[0].props.scope, `R${graphId}`);
});

test('undeclared local variables are rejected before creating a placeholder or any variable', async () => {
    const calls: Array<{ method: string; input: any }> = [];
    const gateway = {
        async callApi(method: string, input: any): Promise<unknown> {
            calls.push({ method, input });
            if (method === 'getGraphList') return [];
            if (method === 'getVarScopeList') return [];
            if (method === 'getVarList') return {};
            return undefined;
        },
    } as unknown as GatewayClient;

    const result = await createGraph(gateway, {
        name: 'Rollback Variables',
        enable: false,
        variables: [{ id: 'result', type: 'number', value: 0 }],
        nodes: [{
            id: 'calc', type: 'varSetNumber', cfg: {},
            props: { id: 'missing', scope: 'rule', elements: [{ type: 'const', value: '1' }] },
            inputs: { input: null }, outputs: { output: [] },
        }],
    });

    assert.equal(result.success, false);
    assert.match(result.error, /missing/);
    assert.ok(calls.every(({ method }) => method.startsWith('get')));
});

test('a missing createVar receipt never authorizes deleting the scope or placeholder', async () => {
    const calls: Array<{ method: string; input: any }> = [];
    const gateway = {
        async callApi(method: string, input: any): Promise<unknown> {
            calls.push({ method, input });
            if (method === 'getGraphList') return [];
            if (method === 'getVarScopeList') return [];
            if (method === 'createVar') throw new Error('提交后响应丢失');
            return undefined;
        },
    } as unknown as GatewayClient;

    const result = await createGraph(gateway, {
        name: 'Ambiguous Create', enable: false,
        variables: [{ id: 'result', type: 'number', value: 0 }],
        nodes: [{ id: 'start', type: 'onLoad', cfg: {}, props: {}, inputs: {}, outputs: { output: [] } }],
    });

    assert.equal(result.success, false);
    assert.equal(result.outcome, 'unknown');
    assert.equal(calls.at(-1)?.method, 'getVarList');
    assert.ok(!calls.some(({ method }) => method.startsWith('delete')));
});

test('a lost placeholder reply triggers a read and stops when the ID cannot be confirmed', async () => {
    const calls: string[] = [];
    const gateway = {
        async callApi(method: string): Promise<unknown> {
            calls.push(method);
            if (method === 'getGraphList') return [];
            if (method === 'getVarScopeList') return [];
            if (method === 'setGraph') throw new Error('提交后响应丢失');
            return undefined;
        },
    } as unknown as GatewayClient;

    const result = await createGraph(gateway, {
        name: 'Ambiguous Shell', enable: false,
        variables: [{ id: 'result', type: 'number', value: 0 }],
        nodes: [{ id: 'start', type: 'onLoad', cfg: {}, props: {}, inputs: {}, outputs: { output: [] } }],
    });

    assert.equal(result.success, false);
    assert.equal(result.outcome, 'unknown');
    assert.ok(calls.includes('getGraph'));
    assert.deepEqual(calls.filter((method) => !method.startsWith('get')), ['setGraph']);
});

test('an ambiguous final write leaves the placeholder and variable alone', async () => {
    const calls: string[] = [];
    let setCount = 0;
    let shell: Graph | undefined;
    const gateway = {
        async callApi(method: string, input: any): Promise<unknown> {
            calls.push(method);
            if (method === 'getGraphList') return shell ? [shell.cfg] : [];
            if (method === 'getGraph') return shell;
            if (method === 'getVarScopeList') return { scopes: [] };
            if (method === 'getVarList') return { result: { type: 'number', value: 0, userData: { name: 'result' } } };
            if (method === 'setGraph') {
                if (++setCount === 2) throw new Error('最终响应丢失');
                shell = input;
            }
            if (method === 'deleteGraph') throw new Error('删除失败');
            return undefined;
        },
    } as unknown as GatewayClient;

    const result = await createGraph(gateway, {
        name: 'Rollback Failure', enable: false,
        variables: [{ id: 'result', type: 'number', value: 0 }],
        nodes: [{ id: 'calc', type: 'varSetNumber', cfg: {}, props: { id: 'result', scope: 'rule', elements: [{ type: 'const', value: '1' }] }, inputs: { input: null }, outputs: { output: [] } }],
    });

    assert.equal(result.success, false);
    assert.equal(setCount, 2);
    assert.equal(result.outcome, 'unknown');
    assert.match(result.error, /状态未知.*保留变量/);
    assert.equal(calls.includes('deleteGraph'), false);
    assert.equal(calls.includes('deleteVar'), false);
});

test('after a definite rejection a confirmed placeholder deletion permits only owned cleanup', async () => {
    const calls: string[] = [];
    let setCount = 0;
    let shell: Graph | undefined;
    const gateway = {
        async callApi(method: string, input: Graph): Promise<unknown> {
            calls.push(method);
            if (method === 'getGraphList') return shell ? [shell.cfg] : [];
            if (method === 'getGraph') return shell;
            if (method === 'getVarScopeList') return { scopes: [] };
            if (method === 'getVarList') return { result: { type: 'number', value: 0, userData: { name: 'result' } } };
            if (method === 'setGraph') {
                if (++setCount === 2) throw new GatewayRejection('rejected');
                shell = input;
            }
            if (method === 'deleteGraph') { shell = undefined; throw new Error('删除响应丢失'); }
            return undefined;
        },
    } as unknown as GatewayClient;

    const result = await createGraph(gateway, {
        name: 'Rollback Confirmed', enable: false,
        variables: [{ id: 'result', type: 'number', value: 0 }],
        nodes: [{ id: 'calc', type: 'varSetNumber', cfg: {}, props: { id: 'result', scope: 'rule', elements: [{ type: 'const', value: '1' }] }, inputs: { input: null }, outputs: { output: [] } }],
    });

    assert.equal(result.success, false);
    assert.equal(calls.at(-1), 'deleteVar');
});

test('更新规则遇到未登记变量时不调用 setGraph', async () => {
    const calls: string[] = [];
    const gateway = {
        async callApi(method: string): Promise<unknown> {
            calls.push(method);
            if (method === 'getGraph') return { id: '1', nodes: [], cfg: {} };
            if (method === 'getGraphList') return [{ id: '1', enable: true, userData: { name: 'Guard' } }];
            if (method === 'getVarList') return {};
            throw new Error(`意外的方法 ${method}`);
        },
    } as unknown as GatewayClient;

    const result = await updateGraph(gateway, '1', {
        baseHash: graphHash([]),
        nodes: [{
            id: 'calc', type: 'varSetNumber', cfg: {},
            props: { id: 'missing', scope: 'R1', elements: [{ type: 'const', value: '1' }] },
            inputs: { input: null }, outputs: { output: [] },
        }],
    });

    assert.equal(result.success, false);
    assert.match('error' in result ? result.error : '', /变量 R1\/missing 不存在/);
    assert.equal(calls.includes('setGraph'), false);
});

function deletionHub(scopes?: string[], failure?: string) {
    const calls: Array<{ method: string; input: unknown }> = [];
    let deleted = false;
    const gateway = {
        async callApi(method: string, input: unknown): Promise<unknown> {
            calls.push({ method, input });
            if (method === 'getGraphList') return deleted ? [] : [{ id: '123', enable: true, userData: { name: 'Demo' } }];
            if (method === 'getGraph') return { id: '123', nodes: [] };
            if (method === 'getVarScopeList') return scopes ? { scopes } : undefined;
            if (method === 'getVarList') return { x: { type: 'string', value: 'demo' } };
            if (method === 'deleteGraph') deleted = failure !== 'deleteGraph';
            if (method === failure) throw new Error('API call timeout');
            return undefined;
        },
    } as unknown as GatewayClient;
    return { calls, gateway };
}

test('删除规则后清理对应的本规则变量作用域', async () => {
    const { calls, gateway } = deletionHub(['R123']);
    const result = await deleteGraph(gateway, '123', { baseHash: graphHash([]) });

    assert.equal(result.success, true);
    assert.deepEqual(calls.filter(({ method }) => method.startsWith('delete')), [
        { method: 'deleteGraph', input: { id: '123' } },
        { method: 'deleteVar', input: { scope: 'R123', all: true } },
    ]);
});

test('删除无本规则变量的规则时不调用 deleteVar', async () => {
    const { gateway, calls } = deletionHub(['global']);
    const result = await deleteGraph(gateway, '123', { baseHash: graphHash([]) });

    assert.equal(result.success, true);
    assert.deepEqual(calls.filter((c) => c.method.startsWith('delete')).map((c) => c.method), ['deleteGraph']);
});

test('an unreadable scope list prevents an incomplete delete', async () => {
    const { gateway, calls } = deletionHub();
    const result = await deleteGraph(gateway, '123', { baseHash: graphHash([]) });
    assert.equal(result.success, false);
    assert.ok(!calls.some((c) => c.method.startsWith('delete')));
});

test('an ambiguous deletion does not clear any variable, even on repeated submission', async () => {
    const { gateway, calls } = deletionHub(['R123'], 'deleteGraph');
    for (let i = 0; i < 2; i++) {
        const result = await deleteGraph(gateway, '123', { baseHash: graphHash([]) });
        assert.equal(!result.success && result.outcome, 'unknown');
    }
    assert.deepEqual(calls.filter((c) => c.method.startsWith('delete')).map((c) => c.method), ['deleteGraph']);
});

test('规则已删除但变量作用域清理失败时报告部分成功', async () => {
    const { gateway } = deletionHub(['R123'], 'deleteVar');
    const result = await deleteGraph(gateway, '123', { baseHash: graphHash([]) });

    assert.equal(result.success, false);
    assert.equal(result.outcome, 'partial');
    assert.match('error' in result ? result.error : '', /规则 123 已删除.*清理失败/);
});

test('a rule writing its own variable values does not stop scope cleanup, but a renamed variable does', async () => {
    for (const [changed, cleaned] of [['value', true], ['name', false]] as const) {
        const { gateway: hub, calls } = deletionHub(['R123']);
        const call = hub.callApi.bind(hub);
        let reads = 0;
        const gateway = { async callApi(method: string, input: Record<string, unknown>) {
            if (method !== 'getVarList') return call(method, input);
            reads++;
            return { x: { type: 'string', value: changed === 'value' ? `v${reads}` : 'demo', userData: { name: changed === 'name' ? `x${reads}` : 'x' } } };
        } } as unknown as GatewayClient;
        const result = await deleteGraph(gateway, '123', { baseHash: graphHash([]) });
        assert.equal(result.success, cleaned, JSON.stringify(result));
        if (!cleaned) assert.equal(!result.success && result.outcome, 'partial');
        assert.deepEqual(calls.filter((c) => c.method.startsWith('delete')).map((c) => c.method), cleaned ? ['deleteGraph', 'deleteVar'] : ['deleteGraph']);
    }
});

test('missing rule metadata is written back as read, without an invented transform', async () => {
    const writes: Array<{ method: string; input: any }> = [];
    let enable = true;
    const gateway = { async callApi(method: string, input: any) {
        if (method === 'getGraph') return { id: '1', nodes: [] };
        if (method === 'getGraphList') return [{ id: '1', enable, userData: { name: 'Legacy', lastUpdateTime: 5 } }];
        writes.push({ method, input });
        if (method === 'changeGraphConfig') enable = input.enable;
        return undefined;
    } } as unknown as GatewayClient;
    const read = await getGraph(gateway, '1');
    assert.ok(read.success);
    assert.equal(Object.hasOwn(read.data!.cfg.userData, 'transform'), false);
    assert.equal((await updateGraph(gateway, '1', { baseHash: graphHash([]), name: 'Renamed' })).success, true);
    assert.equal((await toggleGraph(gateway, '1', false, { baseHash: graphHash([]) })).success, true);
    assert.deepEqual(writes.map((write) => write.method), ['setGraph', 'changeGraphConfig']);
    for (const { input } of writes) assert.equal(Object.hasOwn(input.cfg?.userData ?? input.userData, 'transform'), false);
});

test('改名保留规则顶层扩展，丢失回执后必须核对扩展字段', async () => {
    let saved: Record<string, unknown> | undefined;
    const extension = { user: { data: [0, null, 'abc'] } };
    const gateway = { async callApi(method: string, input: Record<string, unknown>) {
        if (method === 'getGraph') return saved ? { ...saved, extension: null } : { id: '1', nodes: [], extension };
        if (method === 'getGraphList') return [{ id: '1', enable: true }];
        if (method === 'setGraph') saved = input;
        throw new Error('timeout');
    } } as unknown as GatewayClient;
    const result = await updateGraph(gateway, '1', { baseHash: graphHash([]), name: 'Renamed' });
    assert.deepEqual(saved?.extension, extension);
    assert.equal(!result.success && result.outcome, 'unknown');
});

test('a full update fills metadata only on new cards and leaves saved legacy cards untouched', async () => {
    let saved: Graph | undefined;
    const legacy: GraphNode = { id: 'old', type: 'onLoad', cfg: { pos: { x: 0, y: 0 } }, props: {}, inputs: {}, outputs: { output: [] } };
    const gateway = { async callApi(method: string, input: unknown) {
        if (method === 'getGraph') return { id: '1', nodes: [structuredClone(legacy)], cfg: { enable: false } };
        if (method === 'getGraphList') return [{ id: '1', userData: { name: 'Legacy' } }];
        if (method === 'setGraph') saved = input as Graph;
        return undefined;
    } } as unknown as GatewayClient;
    const fresh: GraphNode = { id: 'fresh', type: 'onLoad', cfg: {}, props: {}, inputs: {}, outputs: { output: [] } };
    const result = await updateGraph(gateway, '1', { baseHash: graphHash([legacy]), nodes: [structuredClone(legacy), fresh] });
    assert.equal(result.success, true, JSON.stringify(result));
    assert.deepEqual(saved?.nodes[0].cfg, legacy.cfg);
    assert.equal(saved?.nodes[1].cfg.name, 'onLoad');
    assert.equal(saved?.nodes[1].cfg.version, 1);
    assert.deepEqual(fresh.cfg, {});
});

test('a failed creation names every kept variable when the placeholder cannot be cleaned', async () => {
    const calls: string[] = [];
    const variables: Record<string, unknown> = {};
    let shell: Graph | undefined;
    const gateway = { async callApi(method: string, input: any): Promise<unknown> {
        calls.push(method);
        if (method === 'getGraphList') return shell ? [shell.cfg] : [];
        if (method === 'getGraph') return shell;
        if (method === 'getVarScopeList') return shell ? [`R${shell.id}`] : [];
        if (method === 'getVarList') return variables;
        if (method === 'createVar') {
            variables[input.id] = { type: input.type, value: input.value, userData: input.userData };
            if (input.id === 'observed') throw new Error('响应丢失');
            return undefined;
        }
        if (method === 'setGraph') {
            if (shell) throw new GatewayRejection('rejected');
            shell = input;
        }
        return undefined;
    } } as unknown as GatewayClient;
    const result = await createGraph(gateway, {
        name: 'Kept Variables', enable: false,
        variables: [{ id: 'owned', type: 'number', value: 0 }, { id: 'observed', type: 'number', value: 0 }],
        nodes: [{ id: 'start', type: 'onLoad', cfg: {}, props: {}, inputs: {}, outputs: { output: [] } }],
    });
    assert.equal(!result.success && result.outcome, 'partial');
    assert.match(result.success ? '' : result.error, /占位规则.*保留变量 R\d+\/observed，R\d+\/owned/);
    assert.ok(!calls.some((method) => method === 'deleteVar' || method === 'deleteGraph'));
});
