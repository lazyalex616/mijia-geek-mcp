import assert from 'node:assert/strict';
import test from 'node:test';
import { GatewayRejection, type GatewayClient } from '../../src/core/gateway/client';
import type { Graph, GraphBase, GraphNode } from '../../src/core/types/graph';
import { createGraph, deleteGraph, toggleGraph, updateGraph } from '../../src/core/tools/graph';
import { patchGraph } from '../../src/core/tools/graphEdit';
import { patchGraphV2, putGraphText } from '../../src/core/tools/graphText';
import { graphHash } from '../../src/core/tools/graphHash';
import { deleteVariable, setVariable } from '../../src/core/tools/variable';
import { bindWriteState, WriteState } from '../../src/core/tools/writeSafety';

const nodes: GraphNode[] = [{ id: 'a', type: 'onLoad', cfg: { name: 'onLoad', version: 1, pos: { x: 0, y: 10 } }, inputs: {}, outputs: { output: [] }, props: {} }];
const baseHash = graphHash(nodes);

function hub(mode: 'saved' | 'old' | 'read-failed' | 'mismatch' | 'rejected' | 'late-variable' | 'elsewhere' = 'saved') {
    let graph: Graph = { id: '100', nodes: structuredClone(nodes), cfg: { id: '100', enable: false, uiType: 'graph', userData: { name: 'Demo', lastUpdateTime: 1, transform: { x: 0, y: 0, scale: 1, rotate: 0 } } } };
    const mutations: string[] = [];
    const variables: Record<string, unknown> = {};
    const gateway = { async callApi(method: string, input: any) {
        if (method === 'getDevList') return { devList: {} };
        if (method === 'getGraphList') return [structuredClone(graph.cfg)];
        if (method === 'getGraph') {
            if (mode === 'read-failed' && mutations.includes('setGraph')) throw new Error('unavailable');
            return structuredClone(graph);
        }
        if (method === 'getVarList') return structuredClone(variables);
        if (method === 'getVarScopeList') return ['global'];
        if (method === 'getVarValue') return { value: 7 };
        mutations.push(method);
        if (method === 'createVar') {
            variables[input.id] = structuredClone(input);
            if (mode === 'late-variable') throw new Error('connection closed');
            return;
        }
        if (method === 'setGraph') {
            if (mode === 'rejected' || mode === 'late-variable') throw new GatewayRejection('rejected');
            if (mode !== 'old') graph = structuredClone(input);
            if (mode === 'mismatch') graph.cfg.userData.name = 'External';
            if (mode === 'elsewhere') graph.nodes[0].cfg.pos = { x: 1, y: 10 };
        }
        if (method === 'changeGraphConfig') graph.cfg.enable = input.enable;
        if (method === 'deleteVar') return;
        throw new Error(`API call timeout: ${method}`);
    } } as unknown as GatewayClient;
    return { gateway, mutations, variables };
}

test('all existing-rule operations reject missing and stale revisions before any mutation', async () => {
    const { gateway, mutations } = hub();
    for (const base of [{} as GraphBase, { baseHash: '' }, { baseHash: '0000000000000000' }]) {
        const results = await Promise.all([
            updateGraph(gateway, '100', { ...base, name: 'Changed' }), patchGraph(gateway, '100', { ...base, enable: true }),
            patchGraphV2(gateway, '100', { ...base, add: 'var $R.x number 0\nb onLoad' }),
            putGraphText(gateway, '100', { ...base, text: 'new onLoad' }), deleteGraph(gateway, '100', base), toggleGraph(gateway, '100', true, base),
        ]);
        for (const result of results) assert.match(result.success ? '' : result.error, /baseHash|hash 不一致/);
    }
    assert.deepEqual(mutations, []);
});

test('a position change needs a second revision even through legacy merge or full JSON', async () => {
    const { gateway, mutations } = hub();
    const move = { x: 100, y: 100 };
    const moved = [{ ...nodes[0], cfg: { ...nodes[0].cfg, pos: move } }];
    for (const result of [
        await patchGraph(gateway, '100', { baseHash, merge: [{ id: 'a', cfg: { pos: move } }] }),
        await patchGraphV2(gateway, '100', { baseHash, positions: { a: move } }),
        await updateGraph(gateway, '100', { baseHash, nodes: moved }),
        await putGraphText(gateway, '100', { baseHash, text: 'a onLoad', layout: { mode: 'full' } }),
    ]) assert.match(result.success ? '' : result.error, /baseLayoutHash/);
    assert.deepEqual(mutations, []);
});

test('a replacement or removal cannot clear a rule or create a dependent variable', async () => {
    const { gateway, mutations } = hub();
    for (const result of [
        await updateGraph(gateway, '100', { baseHash, nodes: [] }),
        await patchGraphV2(gateway, '100', { baseHash, removeIds: ['a'], add: 'var $x number 0' }),
        await putGraphText(gateway, '100', { baseHash, text: '# comment only' }),
    ]) assert.equal(result.success, false);
    assert.deepEqual(mutations, []);
});

test('lost receipts with matching contents and variables confirm once without deletion or replay', async () => {
    const { gateway, mutations } = hub();
    const result = await patchGraphV2(gateway, '100', { baseHash, add: 'var $x number 0\nw delay 1s' });
    assert.equal(result.success, true, JSON.stringify(result));
    assert.deepEqual(mutations, ['createVar', 'setGraph']);
    assert.equal((await toggleGraph(gateway, '100', true, { baseHash: result.data!.hash })).success, true);
    assert.equal((await setVariable(gateway, 'x', 7)).success, true);
    assert.deepEqual(mutations, ['createVar', 'setGraph', 'changeGraphConfig', 'setVarValue']);
});

test('old snapshots, missing reads and partial matches hold the rule and its variable across reconnect', async () => {
    for (const mode of ['old', 'read-failed', 'mismatch', 'elsewhere'] as const) {
        const { gateway, mutations } = hub(mode);
        const state = new WriteState();
        bindWriteState(gateway, state);
        const result = await patchGraphV2(gateway, '100', { baseHash, name: 'Renamed', variables: [{ id: 'x', scope: 'global', type: 'number', value: 0 }] });
        assert.equal(!result.success && result.outcome, 'unknown');
        assert.deepEqual(mutations, ['createVar', 'setGraph']);
        const next = hub();
        bindWriteState(next.gateway, state);
        assert.equal((await deleteVariable(next.gateway, 'x')).success, false);
        assert.equal((await deleteGraph(next.gateway, '100', { baseHash })).success, false);
        assert.deepEqual(next.mutations, []);
    }
});

test('a lost variable value write blocks only that variable and settles once it still exists', async () => {
    const { gateway, mutations, variables } = hub();
    variables.x = { type: 'number', value: 7, userData: { name: 'x' } };
    // The hub keeps reporting 7, as if an automation rewrote the value after the lost reply.
    const lost = await setVariable(gateway, 'x', 8);
    assert.equal(!lost.success && lost.outcome, 'unknown');
    const sameScope = await patchGraphV2(gateway, '100', { baseHash, add: 'var $y number 0\nw delay 1s' });
    assert.equal(sameScope.success, true, JSON.stringify(sameScope));
    const edit = { baseHash: sameScope.success ? sameScope.data!.hash : '', name: 'Renamed', variables: [{ id: 'x', scope: 'global', type: 'number' as const, value: 0 }] };
    const first = await patchGraphV2(gateway, '100', edit);
    assert.equal(!first.success && first.outcome, 'reconciled');
    assert.equal((await patchGraphV2(gateway, '100', edit)).success, true);
    assert.deepEqual(mutations, ['setVarValue', 'createVar', 'setGraph', 'setGraph']);
});

test('规则保存未确认时，扩展字段中的变量引用也要阻止删除', async () => {
    const { gateway, mutations } = hub('old');
    const result = await patchGraphV2(gateway, '100', {
        baseHash, merge: [{ id: 'a', props: { vendor: [{ input: { scope: 'global', id: 'x' } }] } }],
    });
    assert.equal(!result.success && result.outcome, 'unknown');
    const deletion = await deleteVariable(gateway, 'x');
    assert.equal(!deletion.success && deletion.outcome, 'unknown');
    assert.deepEqual(mutations, ['setGraph']);
});

test('noteId 指向带有 contents 的普通节点时也不能修改它', async () => {
    const { gateway, mutations } = hub();
    const result = await patchGraphV2(gateway, '100', {
        baseHash, merge: [{ id: 'a', cfg: { contents: [{ insert: '保留\n' }] } }],
        noteId: 'a', note: [{ set: '新备注' }],
    });
    assert.match(result.success ? '' : result.error, /不是备注/);
    assert.deepEqual(mutations, []);
});

test('only acknowledged creations are eligible for cleanup after an explicit rejection', async () => {
    for (const mode of ['rejected', 'late-variable'] as const) {
        const { gateway, mutations } = hub(mode);
        const result = await patchGraphV2(gateway, '100', { baseHash, add: 'var $x number 0\nw delay 1s' });
        assert.equal(result.success, false);
        assert.deepEqual(mutations, mode === 'rejected' ? ['createVar', 'setGraph', 'deleteVar'] : ['createVar', 'setGraph']);
    }
});

test('a lost create response keeps its actual ID and blocks a second generated ID', async () => {
    const { gateway, mutations } = hub('old');
    const request = { name: 'New rule', nodes, enable: false };
    for (let i = 0; i < 2; i++) {
        const result = await createGraph(gateway, request);
        assert.equal(!result.success && result.outcome, 'unknown');
        assert.match(result.success ? '' : result.error, /保存规则 \d{13} 状态未知/);
    }
    assert.deepEqual(mutations, ['setGraph']);
});

test('a failed confirmation attempt cannot create a missing draft rule', async () => {
    const { gateway, mutations } = hub();
    const result = await createGraph(gateway, { graphId: '1000000000002', confirmOnly: true, name: 'Missing', nodes });
    assert.equal(!result.success && result.outcome, 'unknown');
    assert.deepEqual(mutations, []);
});

test('a reference introduced during a failed write prevents compensation', async () => {
    const { gateway, mutations } = hub('rejected');
    const call = gateway.callApi.bind(gateway);
    const racing = { async callApi(method: string, input: Record<string, unknown>) {
        if (mutations.includes('setGraph')) {
            if (method === 'getGraphList') return [{ id: 'other' }];
            if (method === 'getGraph') return { id: 'other', nodes: [{ id: 'used', type: 'varGet', props: { scope: 'global', id: 'x' } }] };
        }
        return call(method, input);
    } } as unknown as GatewayClient;
    const result = await patchGraphV2(racing, '100', { baseHash, add: 'var $x number 0\nw delay 1s' });
    assert.equal(!result.success && result.outcome, 'partial');
    assert.match(result.success ? '' : result.error, /other/);
    assert.deepEqual(mutations, ['createVar', 'setGraph']);
});

test('a configuration change during capability checks cancels the final save', async () => {
    const { gateway, mutations } = hub();
    const call = gateway.callApi.bind(gateway);
    let reads = 0;
    const racing = { async callApi(method: string, input: Record<string, unknown>) {
        if (method === 'getGraph') reads++;
        if (reads > 1 && method === 'getGraphList') return [{ id: '100', enable: false, userData: { name: 'Changed by another client' } }];
        return call(method, input);
    } } as unknown as GatewayClient;
    const result = await updateGraph(racing, '100', { baseHash, name: 'Local' });
    assert.equal(result.success, false);
    assert.deepEqual(mutations, []);
});

test('a toggle rechecks the metadata it would send back to the hub', async () => {
    const { gateway, mutations } = hub();
    const call = gateway.callApi.bind(gateway);
    let reads = 0;
    const racing = { async callApi(method: string, input: Record<string, unknown>) {
        if (method === 'getGraphList' && ++reads === 2) return [{ id: '100', enable: false, userData: { name: 'Other editor' } }];
        return call(method, input);
    } } as unknown as GatewayClient;
    assert.equal((await toggleGraph(racing, '100', true, { baseHash })).success, false);
    assert.deepEqual(mutations, []);
});
