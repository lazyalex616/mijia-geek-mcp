import assert from 'node:assert/strict';
import test from 'node:test';
import type { GatewayClient } from '../../src/core/gateway/client';
import type { GraphNode } from '../../src/core/types/graph';
import { nodesToText, textToNodes, sameNode, type RuleTextContext } from '../../src/core/tools/ruleText';
import { applyNoteOperations, markdownToNoteContents, noteToMarkdown } from '../../src/core/tools/ruleNote';
import { checkGraphLayout, focusIds, parseGatewayLog, patchGraphV2, putGraphText, queryRules } from '../../src/core/tools/graphText';
import { graphHash } from '../../src/core/tools/graphEdit';
import { layoutHash } from '../../src/core/tools/graphHash';
import { clearMiotSpecCache } from '../../src/core/tools/device';

const LAMP_URN = 'urn:test:lamp';
const SPEAKER_URN = 'urn:test:speaker';

function context(): RuleTextContext {
    return {
        scope: 'R100',
        devices: new Map([
            ['lamp1', { name: '客厅灯', urn: LAMP_URN }],
            ['spk1', { name: '客厅音箱', urn: SPEAKER_URN }],
        ]),
        specs: new Map([
            [LAMP_URN, {
                properties: [
                    { siid: 2, piid: 1, desc: 'Light-Switch Status', dtype: 'bool', access: ['read', 'write', 'notify'] },
                    { siid: 2, piid: 2, desc: 'Light-Brightness', dtype: 'uint8', access: ['read', 'write', 'notify'], range: { min: 1, max: 100, step: 1 } },
                ],
                actions: [],
            }],
            [SPEAKER_URN, {
                properties: [{ siid: 2, piid: 1, desc: 'Speaker-Volume', dtype: 'uint8', access: ['read', 'write', 'notify'], range: { min: 5, max: 100, step: 1 } }],
                actions: [{ siid: 7, aiid: 3, desc: 'Intelligent Speaker-Play Text', type: 'action' }],
            }],
        ]),
    };
}

const n = (id: string, type: string, extra: Partial<GraphNode>): GraphNode => ({ id, type, cfg: { name: type, version: 1 }, props: {}, inputs: {}, outputs: { output: [] }, ...extra });

function sample(): GraphNode[] {
    return [
        n('note1', 'nop', { cfg: { name: 'nop', version: 0, background: '#80CAFF', pos: { x: 1, y: 2, width: 528, height: 200 }, contents: [{ attributes: { bold: true }, insert: '用途' }, { insert: '\n第一行' }, { attributes: { list: 'bullet' }, insert: '\n' }] } }),
        n('occ', 'varChange', { props: { scope: 'global', id: 'home', varType: 'number', operator: '=', v1: 1, preload: false }, outputs: { output: ['slp.input'] } }),
        n('slp', 'varGet', { props: { scope: 'global', id: 'sleepMode', varType: 'number', operator: '=', v1: 1 }, inputs: { input: null }, outputs: { output: ['on.trigger'], output2: ['cond.trigger'] } }),
        n('range', 'timeRange', { props: { start: { hour: 16, minute: 0, second: 0 }, end: { hour: 20, minute: 59, second: 59 }, filter: { day: [0, 1, 2, 3, 4, 5, 6] } }, outputs: { output: ['cond.condition'] } }),
        n('cond', 'condition', { inputs: { trigger: null, condition: null }, outputs: { met: ['bri.trigger'], unmet: [] } }),
        n('on', 'deviceOutput', { cfg: { name: 'deviceOutput', version: 1, urn: LAMP_URN, pos: { x: 9, y: 9 } }, props: { did: 'lamp1', siid: 2, piid: 1, value: true }, inputs: { trigger: null }, outputs: { output: ['wait.input'] } }),
        n('bri', 'deviceOutput', { cfg: { name: 'deviceOutput', version: 1, urn: LAMP_URN }, props: { did: 'lamp1', siid: 2, piid: 2, id: 'm2Bright', scope: 'global', dtype: 'number', min: 1, max: 100, step: 1 }, inputs: { trigger: null } }),
        n('wait', 'delay', { cfg: { name: 'delay', version: 1, unit: 's', value: 1.5 }, props: { timeout: 1500 }, inputs: { input: null }, outputs: { output: ['calc.input', 'or1.input1'] } }),
        n('calc', 'varSetNumber', { props: { scope: 'R100', id: 'ms', elements: [{ type: 'const', value: 'now()-' }, { type: 'var', id: 'at', scope: 'R100' }] }, inputs: { input: null } }),
        n('or1', 'signalOr', { inputs: { input0: null, input1: null } }),
        n('get', 'deviceGet', { cfg: { name: 'deviceGet', version: 1, urn: LAMP_URN }, props: { did: 'lamp1', siid: 2, piid: 1, operator: '=', v1: false, dtype: 'boolean' }, inputs: { input: null }, outputs: { output: [], output2: [] } }),
        n('odd', 'deviceOutput', { cfg: { name: 'deviceOutput', version: 0, urn: LAMP_URN, extra: 'x' }, props: { did: 'lamp1', siid: 2, piid: 1, value: false }, inputs: { trigger: null } }),
    ];
}

test('紧凑文本对真实节点结构无损往返', () => {
    const ctx = context();
    const nodes = sample();
    const text = nodesToText(nodes, ctx);
    assert.doesNotMatch(text, / raw \{/);
    const back = textToNodes(text, ctx).nodes;
    assert.equal(back.length, nodes.length);
    nodes.forEach((node, index) => assert.ok(sameNode(back[index], node), `${node.id}\n${JSON.stringify(back[index])}\n${JSON.stringify(node)}`));
});

test('紧凑文本省略默认端口并用变量简写', () => {
    const text = nodesToText(sample(), context());
    assert.match(text, /^slp vget \$sleepMode = 1 -> on \| cond$/m);
    assert.match(text, /^range range 16:00:00-20:59:59 days=0,1,2,3,4,5,6 -> cond\.condition$/m);
    assert.match(text, /^calc vset \$R\.ms = "now\(\)-\{\{\$R\.at\}\}"$/m);
    assert.match(text, /^bri set lamp1 2\/2 = \$m2Bright$/m);
    assert.match(text, /^wait delay 1\.5s -> calc, or1\.input1$/m);
    assert.match(text, /^odd set lamp1 2\/1 = false \+\{"cfg":\{"version":0,"extra":"x"\}\}$/m);
    assert.match(text, /^<<< note1\n\*\*用途\*\*\n- 第一行\n>>>$/m);
});

test('文本可写设备名称并自动补全 URN、dtype 与动态范围', () => {
    const ctx = context();
    const { nodes } = textToNodes('a in 客厅灯 2/1 = true -> b\nb set "客厅灯" 2/2 = $m1Bright', ctx);
    assert.equal(nodes[0].props.did, 'lamp1');
    assert.equal(nodes[0].props.dtype, 'boolean');
    assert.equal(nodes[0].cfg.urn, LAMP_URN);
    assert.deepEqual(nodes[0].outputs, { output: ['b.trigger'] });
    assert.deepEqual(nodes[1].props, { did: 'lamp1', siid: 2, piid: 2, id: 'm1Bright', scope: 'global', dtype: 'number', min: 1, max: 100, step: 1 });
});

test('文本解析报告行号与常见错误', () => {
    const ctx = context();
    assert.throws(() => textToNodes('a delay 5 -> b', ctx), /第 1 行：时长/);
    assert.throws(() => textToNodes('a delay 5s -> ghost', ctx), /连线目标 ghost 不存在/);
    assert.throws(() => textToNodes('a delay 5s\na delay 3s', ctx), /重复/);
    assert.throws(() => textToNodes('o signalOr\na delay 5s -> o', ctx), /需要写明端口/);
});

test('h 写成 cfg.unit=hour，读回仍是 h；旧规则的 unit=h 无损往返', () => {
    const ctx = context();
    const [node] = textToNodes('w delay 2h', ctx).nodes;
    assert.deepEqual(node.cfg, { name: 'delay', version: 1, unit: 'hour', value: 2 });
    assert.equal(node.props.timeout, 7200000);
    assert.equal(nodesToText([node], ctx), 'w delay 2h');
    const legacy = n('old', 'delay', { cfg: { name: 'delay', version: 1, unit: 'h', value: 1 }, props: { timeout: 3600000 }, inputs: { input: null } });
    const text = nodesToText([legacy], ctx);
    assert.ok(sameNode(textToNodes(text, ctx).nodes[0], legacy), text);
});

test('布尔属性 = $变量 写 dtype=boolean 且不带范围，数值属性不变', () => {
    const { nodes } = textToNodes('a set lamp1 2/1 = $R.on\nb set lamp1 2/2 = $R.bri', context());
    assert.deepEqual(nodes[0].props, { did: 'lamp1', siid: 2, piid: 1, id: 'on', scope: 'R100', dtype: 'boolean' });
    assert.deepEqual(nodes[1].props, { did: 'lamp1', siid: 2, piid: 2, id: 'bri', scope: 'R100', dtype: 'number', min: 1, max: 100, step: 1 });
});

test('解析时拒绝网关不接受的取值：非整数日落偏移、零时长持续、零超时事件先后', () => {
    const ctx = context();
    assert.throws(() => textToNodes('s sunset -1.5 @31.2,121.4', ctx), /第 1 行：.*整数分钟/);
    assert.doesNotThrow(() => textToNodes('s sunrise +30 @31.2,121.4', ctx));
    assert.throws(() => textToNodes('a delay 1s\nl last 0s', ctx), /第 2 行：.*大于 0/);
    assert.throws(() => textToNodes('e eventSequence +{"props":{"timeout":0}}', ctx), /大于 0/);
    assert.doesNotThrow(() => textToNodes('e eventSequence +{"props":{"timeout":5000}}', ctx));
});

test('@tts 宏展开为读音量、设音量、播报和恢复，并声明变量', () => {
    const { nodes, variables } = textToNodes('next delay 1s\n@tts hi 客厅音箱 volume=50 text=$R.say -> next', context());
    assert.deepEqual(nodes.map((node) => node.id), ['next', 'hi', 'hiSet', 'hiWait', 'hiSay', 'hiRest', 'hiBack']);
    assert.equal(nodes.find((node) => node.id === 'hiSet')!.props.value, 50);
    assert.deepEqual(nodes.find((node) => node.id === 'hiSay')!.props.ins, [{ dtype: 'string', id: 'say', piid: 1, scope: 'R100' }]);
    assert.deepEqual(nodes.find((node) => node.id === 'hiSay')!.outputs, { output: ['next.input'] });
    assert.deepEqual(nodes.find((node) => node.id === 'hiWait')!.outputs, { output: ['hiSay.trigger', 'hiRest.input'] });
    assert.equal(nodes.find((node) => node.id === 'hiBack')!.props.id, 'hiVol');
    assert.deepEqual(variables, [{ id: 'hiVol', scope: 'R100', type: 'number', value: 0, name: 'hi 播报前音量' }]);
});

test('@pulse 宏先置 0 再置 1 并在保持后回 0', () => {
    const { nodes } = textToNodes('@pulse arr $homeArrival hold=3min', context());
    assert.deepEqual(nodes.map((node) => [node.id, node.type]), [['arr', 'varSetNumber'], ['arrGap', 'delay'], ['arrOn', 'varSetNumber'], ['arrHold', 'delay'], ['arrOff', 'varSetNumber']]);
    assert.equal(nodes[1].props.timeout, 10);
    assert.equal(nodes[3].props.timeout, 180000);
});

test('备注 Markdown 往返，并支持按段追加、替换和变更记录', () => {
    const contents = markdownToNoteContents('**用途**\n- 一\n\n**变更**\n- 2026-01-01 旧');
    assert.equal(noteToMarkdown(contents), '**用途**\n- 一\n\n**变更**\n- 2026-01-01 旧');
    const md = applyNoteOperations(noteToMarkdown(contents)!, [
        { section: '用途', append: '二' },
        { replace: '一', with: '壹' },
        { changelog: '2026-02-02 新' },
        { section: '陷阱', append: '新段' },
    ]);
    assert.equal(md, '**用途**\n- 壹\n- 二\n\n**变更**\n- 2026-02-02 新\n- 2026-01-01 旧\n\n**陷阱**\n- 新段');
    assert.throws(() => applyNoteOperations('甲甲', [{ replace: '甲', with: '乙' }]), /出现 2 次/);
});

test('不支持的备注格式返回 null，由调用方保留原始 JSON', () => {
    assert.equal(noteToMarkdown([{ insert: '红字', attributes: { color: 'red' } }, { insert: '\n' }]), null);
    const ctx = context();
    const nodes = [n('note1', 'nop', { cfg: { name: 'nop', version: 0, contents: [{ insert: 'a', attributes: { italic: true } }, { insert: '\n' }] } })];
    const text = nodesToText(nodes, ctx);
    assert.match(text, /^note1 nop \+\{/);
    assert.ok(sameNode(textToNodes(text, ctx).nodes[0], nodes[0]));
});

test('focusIds 返回上下游指定步数内的节点', () => {
    const ids = focusIds(sample(), ['wait'], 1);
    assert.deepEqual([...ids].sort(), ['calc', 'on', 'or1', 'wait']);
});

test('parseGatewayLog 按规则、节点和时间过滤并统计次数', () => {
    const now = Date.UTC(2026, 0, 1, 12, 0, 0);
    const raw = [
        `3|${now - 30 * 60000}|l|g1|a.output|b.input|null`,
        `3|${now - 30 * 60000}|i|g1|b|1`,
        `3|${now - 20 * 60000}|i|g1|c|[true]`,
        `3|${now - 20 * 60000}|i|g1|c|success`,
        `3|${now - 10 * 60000}|i|g2|b|0`,
        `3|${now - 90 * 60000}|i|g1|b|old`,
    ].join('\n');
    const { entries, counts } = parseGatewayLog(raw, { graph: 'g1', minutes: 60 }, now);
    assert.equal(entries.length, 4);
    assert.equal(entries[0].time, '2026-01-01 19:30:00.000');
    assert.deepEqual(counts, { 'g1/b': 1, 'g1/c': 1 });
    const crlf = raw.split('\n').join('\r\n') + '\r\n3|9e20|i|g1|a|bad';
    assert.deepEqual(parseGatewayLog(crlf, { graph: 'g1', summary: true }, now), { entries: [], counts });
    assert.equal(parseGatewayLog(raw, { graph: 'g1', nodes: ['c'], minutes: 60 }, now).entries.length, 2);
});

// ==================== 写入事务 ====================

function fakeGateway(initial: GraphNode[], vars: Record<string, Record<string, { type: string }>> = {}) {
    let nodes = structuredClone(initial);
    const calls: Array<{ method: string; params: any }> = [];
    const devList = { lamp1: { name: '客厅灯', model: 'm', modelName: 'M', online: true, roomName: 'R', urn: LAMP_URN } };
    const gateway = {
        async callApi(method: string, params: any): Promise<unknown> {
            calls.push({ method, params });
            if (method === 'getGraph') return { id: '100', nodes: structuredClone(nodes), cfg: { id: '100', enable: true, uiType: 'graph', userData: { name: 'R', lastUpdateTime: 0, transform: { x: 0, y: 0, scale: 1, rotate: 0 } } } };
            if (method === 'getGraphList') return [{ id: '100', enable: true, userData: { name: 'R' } }];
            if (method === 'getDevList') return { devList };
            if (method === 'getVarList') return vars[params.scope] || {};
            if (method === 'createVar') {
                vars[params.scope] = vars[params.scope] || {};
                vars[params.scope][params.id] = { type: params.type };
                return undefined;
            }
            if (method === 'deleteVar') return undefined;
            if (method === 'setGraph') {
                nodes = structuredClone(params.nodes);
                return undefined;
            }
            throw new Error(`意外的方法 ${method}`);
        },
    } as unknown as GatewayClient;
    return { gateway, calls, current: () => nodes };
}

const specOk = { services: [{ iid: 2, description: 'Light', properties: [{ iid: 1, description: 'Switch Status', format: 'bool', access: ['read', 'write', 'notify'] }, { iid: 2, description: 'Brightness', format: 'uint8', access: ['read', 'write', 'notify'], 'value-range': [1, 100, 1] }] }] };

async function withSpec<T>(fn: () => Promise<T>): Promise<T> {
    clearMiotSpecCache();
    const original = globalThis.fetch;
    globalThis.fetch = (async () => new Response(JSON.stringify(specOk), { status: 200 })) as typeof fetch;
    try {
        return await fn();
    } finally {
        globalThis.fetch = original;
        clearMiotSpecCache();
    }
}

const base = (): GraphNode[] => [
    n('note1', 'nop', { cfg: { name: 'nop', version: 0, background: '#80CAFF', pos: { x: 100, y: -500, width: 528, height: 200 }, contents: markdownToNoteContents('**用途**\n- 开灯\n\n**变更**\n- 2026-01-01 新建') } }),
    n('start', 'onLoad', { cfg: { name: 'onLoad', version: 1, pos: { x: 1, y: 2 } }, outputs: { output: ['on.trigger'] } }),
    n('on', 'deviceOutput', { cfg: { name: 'deviceOutput', version: 1, urn: LAMP_URN, pos: { x: 3, y: 4 } }, props: { did: 'lamp1', siid: 2, piid: 1, value: true }, inputs: { trigger: null } }),
];

test('patchGraphV2 一次完成新增、改连线、备注、建变量并回读', async () => {
    await withSpec(async () => {
        const { gateway, calls, current } = fakeGateway(base());
        const result = await patchGraphV2(gateway, '100', {
            baseHash: graphHash(base()),
            add: 'var $R.at number 0 "时间"\nwait delay 2s -> dim\ndim set 客厅灯 2/2 = 1',
            merge: [{ id: 'on', outputs: { output: ['wait.input'] } }],
            note: [{ section: '用途', append: '两秒后调暗' }, { changelog: '2026-02-01 增加调暗' }],
        });
        assert.equal(result.success, true, JSON.stringify(result));
        const data = result.success ? result.data! : undefined;
        assert.deepEqual(data!.added, ['wait', 'dim']);
        assert.deepEqual(data!.changed.sort(), ['note1', 'on']);
        assert.equal(data!.noteChanged, true);
        assert.deepEqual(data!.createdVariables, ['R100/at']);
        assert.match(data!.diff, /^wait delay 2s -> dim$/m);
        assert.match(data!.diff, /<<< note1 改动\n\+ - 两秒后调暗\n\+ - 2026-02-01 增加调暗\n>>>/);
        assert.doesNotMatch(data!.diff, /开灯/);
        assert.equal(calls.filter((call) => call.method === 'setGraph').length, 1);
        const saved = current();
        assert.deepEqual(saved.find((node) => node.id === 'on')!.cfg.pos, { x: 3, y: 4 });
        assert.equal(noteToMarkdown(saved.find((node) => node.id === 'note1')!.cfg.contents), '**用途**\n- 开灯\n- 两秒后调暗\n\n**变更**\n- 2026-02-01 增加调暗\n- 2026-01-01 新建');
        assert.equal((saved.find((node) => node.id === 'note1')!.cfg.pos as any).x, 100);
        assert.equal(data!.hash, graphHash(saved));
    });
});

test('patchGraphV2 add 遇到已有 ID 拒绝，replace 遇到不存在 ID 拒绝，均不写入', async () => {
    await withSpec(async () => {
        const { gateway, calls } = fakeGateway(base());
        const added = await patchGraphV2(gateway, '100', { baseHash: graphHash(base()), add: 'on set 客厅灯 2/1 = false' });
        assert.equal(added.success, false);
        assert.match('error' in added ? added.error : '', /已存在/);
        const replaced = await patchGraphV2(gateway, '100', { baseHash: graphHash(base()), replace: 'ghost delay 1s' });
        assert.equal(replaced.success, false);
        assert.match('error' in replaced ? replaced.error : '', /不存在/);
        assert.equal(calls.some((call) => call.method === 'setGraph' || call.method === 'createVar'), false);
    });
});

test('patchGraphV2 rejects invalid capability values before creating any variables', async () => {
    await withSpec(async () => {
        const { gateway, calls } = fakeGateway(base());
        const result = await patchGraphV2(gateway, '100', { baseHash: graphHash(base()), add: 'var $R.x number 0\nbad set 客厅灯 2/2 = 500' });
        assert.equal(result.success, false);
        assert.match(result.error, /超出范围/);
        assert.ok(!calls.some((call) => call.method === 'createVar' || call.method === 'deleteVar'));
        assert.equal(calls.some((call) => call.method === 'setGraph'), false);
    });
});

test('patchGraphV2 dryRun 只返回改动不写入', async () => {
    await withSpec(async () => {
        const { gateway, calls } = fakeGateway(base());
        const result = await patchGraphV2(gateway, '100', { baseHash: graphHash(base()), replace: 'on set 客厅灯 2/1 = false', dryRun: true });
        assert.equal(result.success, true);
        assert.deepEqual(result.success && result.data!.changed, ['on']);
        assert.equal(calls.some((call) => call.method === 'setGraph'), false);
    });
});

test('patchGraphV2 名称与启用状态随节点改动一次写入，只改名称也只写一次', async () => {
    await withSpec(async () => {
        const { gateway, calls, current } = fakeGateway(base());
        const result = await patchGraphV2(gateway, '100', { baseHash: graphHash(base()), add: 'wait delay 1s', name: '新名字', enable: false });
        assert.equal(result.success, true, JSON.stringify(result));
        const writes = calls.filter((call) => call.method === 'setGraph');
        assert.equal(writes.length, 1);
        assert.equal(writes[0].params.cfg.userData.name, '新名字');
        assert.equal(writes[0].params.cfg.enable, false);
        assert.equal(result.success && result.data!.hash, graphHash(current()));
        assert.match(result.success ? result.data!.message : '', /名称改为「新名字」，已停用/);
    });
    await withSpec(async () => {
        const { gateway, calls, current } = fakeGateway(base());
        const result = await patchGraphV2(gateway, '100', { baseHash: graphHash(base()), name: '只改名' });
        assert.equal(result.success, true, JSON.stringify(result));
        const writes = calls.filter((call) => call.method === 'setGraph');
        assert.equal(writes.length, 1);
        assert.equal(writes[0].params.cfg.userData.name, '只改名');
        assert.equal(writes[0].params.cfg.enable, true);
        assert.equal(result.success && result.data!.hash, graphHash(current()));
        assert.deepEqual(result.success && result.data!.changed, []);
    });
    await withSpec(async () => {
        const { gateway, calls } = fakeGateway(base());
        const result = await patchGraphV2(gateway, '100', { baseHash: graphHash(base()), name: 'R', enable: true });
        assert.equal(result.success && result.data!.message, '无变化');
        assert.equal(calls.some((call) => call.method === 'setGraph'), false);
    });
});

test('patchGraphV2 新出现的结构警告随结果返回且照常写入', async () => {
    await withSpec(async () => {
        const { gateway, calls } = fakeGateway(base());
        const result = await patchGraphV2(gateway, '100', { baseHash: graphHash(base()), add: 'again delay 1s -> on' });
        assert.equal(result.success, true, JSON.stringify(result));
        const warnings = result.success ? result.data!.warnings || [] : [];
        assert.equal(warnings.length, 1);
        assert.match(warnings[0], /^\[on\] 输入端口 "on\.trigger" 接了 2 条线/);
        assert.equal(calls.filter((call) => call.method === 'setGraph').length, 1);
    });
});

test('putGraphText 按文本差异写入，拒绝过期 hash', async () => {
    await withSpec(async () => {
        const { gateway } = fakeGateway(base());
        const stale = await putGraphText(gateway, '100', { text: 'x onLoad', baseHash: '0000000000000000' });
        assert.equal(stale.success, false);
        const first = await patchGraphV2(gateway, '100', { baseHash: graphHash(base()), dryRun: true, replace: 'on set 客厅灯 2/1 = true' });
        assert.equal(first.success && first.data!.message, '无变化');
    });
    await withSpec(async () => {
        const { gateway, current } = fakeGateway(base());
        const ctx = { scope: 'R100', devices: new Map([['lamp1', { name: '客厅灯', urn: LAMP_URN }]]), specs: new Map() } as RuleTextContext;
        const text = nodesToText(base(), ctx).replace('on set lamp1 2/1 = true', 'on set lamp1 2/1 = false');
        const result = await putGraphText(gateway, '100', { text, baseHash: graphHash(base()) });
        assert.equal(result.success, true, JSON.stringify(result));
        assert.deepEqual(result.success && result.data!.changed, ['on']);
        assert.equal(current().find((node) => node.id === 'on')!.props.value, false);
        assert.ok(result.success && result.data!.text?.includes('on set lamp1 2/1 = false'));
    });
});

test('queryRules 按变量与设备在服务端筛选节点', async () => {
    const nodes = sample();
    const gateway = {
        async callApi(method: string, params: any): Promise<unknown> {
            if (method === 'getGraphList') return [{ id: '100', enable: true, userData: { name: '客厅' } }];
            if (method === 'getDevList') return { devList: { lamp1: { name: '客厅灯', urn: LAMP_URN } } };
            if (method === 'getGraph') return { id: params.id, nodes };
            throw new Error(method);
        },
    } as unknown as GatewayClient;
    const byVar = await queryRules(gateway, { variable: '$sleepMode' });
    assert.equal(byVar.success, true);
    assert.equal(byVar.success && byVar.data!.hits[0].lines, 'slp vget $sleepMode = 1 -> on | cond');
    const byDevice = await queryRules(gateway, { device: '客厅灯', property: '2/2' });
    assert.equal(byDevice.success && byDevice.data!.hits[0].lines.split('\n').length, 1);
});

test('时间段、定时、日出和日落区分原生「每天」与自定义星期，七天全选也保留', () => {
    const ctx = context();
    for (const head of ['r range 12:00:00-02:00:00', 'a at 07:10:00', 's sunrise +15 @30,120', 'e sunset -30 @30,120']) {
        for (const [suffix, filter] of [
            ['', {}],
            [' days=6,0', { day: [6, 0] }],
            [' days=0,1,2,3,4,5,6', { day: [0, 1, 2, 3, 4, 5, 6] }],
        ] as const) {
            const text = head + suffix;
            const { nodes } = textToNodes(text, ctx);
            assert.deepEqual(nodes[0].props.filter, filter, text);
            assert.equal(nodesToText(nodes, ctx), text);
        }
    }
});

test('putGraphText 原样写回保留自定义全选，省略 days 时改为每天并提示', async () => {
    const initial = [n('r', 'timeRange', {
        cfg: { name: 'timeRange', version: 1, pos: { x: 1, y: 2 } },
        props: { start: { hour: 12, minute: 0, second: 0 }, end: { hour: 2, minute: 0, second: 0 }, filter: { day: [0, 1, 2, 3, 4, 5, 6] } },
    })];
    const { gateway, calls, current } = fakeGateway(initial);
    const baseHash = graphHash(initial);
    const kept = await putGraphText(gateway, '100', { text: nodesToText(initial, context()), baseHash });
    assert.equal(kept.success && kept.data!.message, '无变化');
    assert.equal(calls.some((call) => call.method === 'setGraph'), false);

    const text = 'r range 12:00:00-02:00:00';
    const daily = await putGraphText(gateway, '100', { text, baseHash });
    assert.equal(daily.success && daily.data!.text, text);
    assert.match(daily.success ? (daily.data!.warnings || []).join('\n') : '', /r 的日期过滤由「自定义.*」改为「每天」/);
    assert.deepEqual(current()[0].props.filter, {});
});

test('定时与时间段支持法定工作日 / 节假日简写并无损往返', () => {
    const ctx = context();
    const nodes: GraphNode[] = [
        n('am', 'alarmClock', { cfg: { name: 'alarmClock', version: 1, happenType: 'now', tempOffset: 0 }, props: { type: 'periodicAlarm', hour: 7, minute: 10, second: 0, filter: { inHoliday: false } } }),
        n('hol', 'timeRange', { props: { start: { hour: 9, minute: 0, second: 0 }, end: { hour: 18, minute: 0, second: 0 }, filter: { inHoliday: true } } }),
    ];
    const text = nodesToText(nodes, ctx);
    assert.match(text, /^am at 07:10:00 days=workday$/m);
    assert.match(text, /^hol range 09:00:00-18:00:00 days=holiday$/m);
    const back = textToNodes(text, ctx).nodes;
    nodes.forEach((node, index) => assert.ok(sameNode(back[index], node), JSON.stringify(back[index])));
});

test('patchGraphV2 改写定时节点丢掉法定工作日时返回 warning', async () => {
    const holidayBase = (): GraphNode[] => [
        n('am', 'alarmClock', { cfg: { name: 'alarmClock', version: 1, happenType: 'now', tempOffset: 0, pos: { x: 1, y: 2 } }, props: { type: 'periodicAlarm', hour: 11, minute: 0, second: 0, filter: { inHoliday: false } }, outputs: { output: ['on.trigger'] } }),
        n('on', 'deviceOutput', { cfg: { name: 'deviceOutput', version: 1, urn: LAMP_URN, pos: { x: 3, y: 4 } }, props: { did: 'lamp1', siid: 2, piid: 1, value: true }, inputs: { trigger: null } }),
    ];
    await withSpec(async () => {
        const { gateway } = fakeGateway(holidayBase());
        const lost = await patchGraphV2(gateway, '100', { baseHash: graphHash(holidayBase()), replace: 'am at 11:30:00 -> on', dryRun: true });
        assert.equal(lost.success, true, JSON.stringify(lost));
        assert.deepEqual(lost.success && lost.data!.changed, ['am']);
        assert.match(lost.success ? (lost.data!.warnings || []).join('\n') : '', /am 的日期过滤由「法定工作日」改为「每天」/);
        const kept = await patchGraphV2(gateway, '100', { baseHash: graphHash(holidayBase()), replace: 'am at 11:30:00 days=workday -> on', dryRun: true });
        assert.equal(kept.success && kept.data!.warnings, undefined);
    });
});

test('putGraphText 文本省略 cfg.simplified 时沿用网关上的值，显式写出时按文本修改', async () => {
    const simplifiedBase = (): GraphNode[] => [
        n('start', 'onLoad', { cfg: { name: 'onLoad', version: 1, simplified: true, pos: { x: 1, y: 2, width: 190, height: 90 } }, outputs: { output: ['on.trigger'] } }),
        n('on', 'deviceOutput', { cfg: { name: 'deviceOutput', version: 1, urn: LAMP_URN, simplified: true, pos: { x: 300, y: 4, width: 190, height: 90 } }, props: { did: 'lamp1', siid: 2, piid: 1, value: true }, inputs: { trigger: null } }),
    ];
    await withSpec(async () => {
        const { gateway, current, calls } = fakeGateway(simplifiedBase());
        const omitted = await putGraphText(gateway, '100', { text: 'start onLoad -> on\non set lamp1 2/1 = true', baseHash: graphHash(simplifiedBase()) });
        assert.equal(omitted.success, true, JSON.stringify(omitted));
        assert.equal(omitted.success && omitted.data!.message, '无变化');
        assert.equal(calls.some((call) => call.method === 'setGraph'), false);
        const changed = await putGraphText(gateway, '100', { baseHash: graphHash(simplifiedBase()), text: 'start onLoad -> on\non set lamp1 2/1 = false' });
        assert.equal(changed.success, true, JSON.stringify(changed));
        assert.deepEqual(changed.success && changed.data!.changed, ['on']);
        assert.equal(current().find((node) => node.id === 'on')!.cfg.simplified, true);
        assert.equal(current().find((node) => node.id === 'start')!.cfg.simplified, true);
    });
    await withSpec(async () => {
        const { gateway, current } = fakeGateway(simplifiedBase());
        const result = await putGraphText(gateway, '100', { baseHash: graphHash(simplifiedBase()), text: 'start onLoad -> on\non set lamp1 2/1 = true +{"cfg":{"simplified":false}}' });
        assert.equal(result.success, true, JSON.stringify(result));
        assert.deepEqual(result.success && result.data!.changed, ['on']);
        assert.equal(current().find((node) => node.id === 'on')!.cfg.simplified, false);
    });
});

test('cfg.simplified 两种取值都能经紧凑文本无损往返', () => {
    const ctx = context();
    for (const simplified of [true, false]) {
        const nodes = [n('on', 'deviceOutput', { cfg: { name: 'deviceOutput', version: 1, urn: LAMP_URN, simplified }, props: { did: 'lamp1', siid: 2, piid: 1, value: true }, inputs: { trigger: null } })];
        const back = textToNodes(nodesToText(nodes, ctx), ctx).nodes;
        assert.ok(sameNode(back[0], nodes[0]), JSON.stringify(back[0]));
    }
});

test('checkGraphLayout 的 layoutHash 对应已保存坐标，预览结果另给 previewLayoutHash', async () => {
    const { gateway, calls } = fakeGateway(base());
    const savedHash = layoutHash(base());
    const plain = await checkGraphLayout(gateway, '100');
    assert.equal(plain.success, true, JSON.stringify(plain));
    assert.equal(plain.success && plain.data!.layoutHash, savedHash);
    assert.equal(plain.success && plain.data!.previewLayoutHash, undefined);
    const preview = await checkGraphLayout(gateway, '100', { positions: { on: { x: 900, y: 900 } } });
    assert.equal(preview.success, true, JSON.stringify(preview));
    const data = preview.success ? preview.data! : undefined;
    assert.equal(data!.layoutHash, savedHash);
    assert.ok(data!.previewLayoutHash && data!.previewLayoutHash !== savedHash);
    assert.deepEqual(data!.moved, ['on']);
    assert.equal(calls.some((call) => call.method === 'setGraph'), false);
});
test('modeSwitch 的 | 分段按位置对应 output0、output1，且不生成 output 端口', () => {
    const ctx = context();
    const { nodes } = textToNodes('m modeSwitch -> a | b\na delay 1s\nb delay 2s', ctx);
    assert.deepEqual(nodes[0].outputs, { output0: ['a.input'], output1: ['b.input'] });
    assert.equal('output' in nodes[0].outputs, false);
});

test('modeSwitch 经紧凑文本无损往返，含空分支和末尾空端口', () => {
    const ctx = context();
    const cases: Array<Record<string, string[]>> = [
        { output0: ['a.input'], output1: ['b.input'] },
        { output0: ['a.input'], output1: [], output2: ['b.input'] },
        { output0: ['a.input'], output1: [] },
        {},
    ];
    for (const outputs of cases) {
        const nodes = [
            n('m', 'modeSwitch', { inputs: { input: null }, outputs }),
            n('a', 'delay', { cfg: { name: 'delay', version: 1, unit: 's', value: 1 }, props: { timeout: 1000 }, inputs: { input: null }, outputs: { output: [] } }),
            n('b', 'delay', { cfg: { name: 'delay', version: 1, unit: 's', value: 2 }, props: { timeout: 2000 }, inputs: { input: null }, outputs: { output: [] } }),
        ];
        const text = nodesToText(nodes, ctx);
        assert.doesNotMatch(text, / raw \{/, text);
        const back = textToNodes(text, ctx).nodes;
        nodes.forEach((node, index) => assert.ok(sameNode(back[index], node), `${text}\n${JSON.stringify(back[index])}`));
        if (outputs.output0 && Object.keys(outputs).length === 2 && outputs.output1.length > 0) assert.match(text, /^m modeSwitch -> a \| b$/m);
    }
});
test('备注 replace 的 with 原样插入，不解析 $& 等替换模式', () => {
    assert.equal(applyNoteOperations('**用途**\n- 价格 10', [{ replace: '10', with: '$& 元 $1' }]), '**用途**\n- 价格 $& 元 $1');
});

test('备注 replace 拒绝空字符串', () => {
    assert.throws(() => applyNoteOperations('ab', [{ replace: '', with: 'x' }]), /不能是空字符串/);
});

test('noteToMarkdown 无法原样转回时返回 null（正文含 \\r）', () => {
    assert.equal(noteToMarkdown([{ insert: 'a\rb\n' }]), null);
    assert.equal(noteToMarkdown([{ insert: 'a\n' }]), 'a');
});

test('备注 Delta 分段与规范形式不同时不用备注块，正文修改不会被差异覆盖', () => {
    const ctx = context();
    const nodes = [n('note1', 'nop', { cfg: { name: 'nop', version: 0, background: '#80CAFF', contents: [{ insert: 'ab' }, { insert: 'c\n' }] } })];
    const text = nodesToText(nodes, ctx);
    assert.doesNotMatch(text, /<<</);
    assert.match(text, /^note1 /);
    const back = textToNodes(text, ctx).nodes;
    assert.ok(sameNode(back[0], nodes[0]), JSON.stringify(back[0]));
});

test('时间与日期过滤超出范围时报错', () => {
    const ctx = context();
    assert.throws(() => textToNodes('a at 24:00:00', ctx), /时间超出范围/);
    assert.throws(() => textToNodes('a at 07:60:00', ctx), /时间超出范围/);
    assert.throws(() => textToNodes('a range 09:00:00-18:00:60', ctx), /时间超出范围/);
    assert.throws(() => textToNodes('a at 07:00:00 days=1,7', ctx), /days 只能是 0-6/);
    assert.throws(() => textToNodes('a at 07:00:00 days=-1', ctx), /days 只能是 0-6/);
    assert.deepEqual(textToNodes('a at 23:59:59 days=0,6', ctx).nodes[0].props, { type: 'periodicAlarm', hour: 23, minute: 59, second: 59, filter: { day: [0, 6] } });
});

test('越界的已有定时节点退回 raw 行，仍可无损往返', () => {
    const ctx = context();
    const nodes = [n('am', 'alarmClock', { cfg: { name: 'alarmClock', version: 1, happenType: 'now', tempOffset: 0 }, props: { type: 'periodicAlarm', hour: 24, minute: 0, second: 0, filter: { day: [0, 1, 2, 3, 4, 5, 6] } } })];
    const text = nodesToText(nodes, ctx);
    assert.match(text, /^am raw /);
    assert.ok(sameNode(textToNodes(text, ctx).nodes[0], nodes[0]));
});

test('text searches keep the matching note ID and block together', async () => {
    const note = n('memo', 'nop', { cfg: { name: 'nop', version: 0, background: '#80CAFF', contents: markdownToNoteContents('A\nneedle\nB') } });
    const { gateway } = fakeGateway([note, n('other', 'onLoad', {})]);
    const result = await queryRules(gateway, { contains: 'needle' });
    assert.equal(result.success && result.data!.hits[0].lines, '<<< memo\nA\nneedle\nB\n>>>');
});

test('raw nodes preserve unknown fields and var is a legal node ID', () => {
    const ctx = context();
    const nodes = [{ ...n('var', 'onLoad', {}), extension: { value: 'keep' } }];
    const text = nodesToText(nodes, ctx);
    assert.match(text, /^var raw /);
    assert.deepEqual(textToNodes(text, ctx).nodes, nodes);
    assert.equal(textToNodes('var onLoad', ctx).nodes[0].id, 'var');
    assert.equal(textToNodes('var\t$R.x number 0', ctx).variables[0].id, 'x');
});

test('既有下划线 ID 的普通卡片和备注可以通过 raw 行无损往返', () => {
    const ctx = context();
    const nodes = [n('prior_name', 'onLoad', {}), { ...sample()[0], id: 'prior_note' }, n('# old node', 'onLoad', {})];
    const exported = nodesToText(nodes, ctx);
    const restored = textToNodes(exported, ctx).nodes;
    assert.equal(restored.length, nodes.length);
    assert.ok(nodes.every((node, i) => sameNode(restored[i], node)));
    assert.throws(() => textToNodes('new_name onLoad', ctx), /节点 ID/);
});

test('raw 行内外节点 ID 不一致时拒绝覆盖', () => {
    assert.throws(() => textToNodes('a raw {"id":"b","type":"onLoad"}', context()), /ID 不一致/);
});

test('备注块的差异不能静默覆盖正文', () => {
    assert.throws(() => textToNodes('<<< n +{"cfg":{"contents":null}}\n正文\n>>>', context()), /覆盖备注正文/);
});

test('同 ID 替换掉备注时，预览也必须报告备注变化', async () => {
    const before = [sample()[0]];
    const { gateway } = fakeGateway(before);
    const preview = await putGraphText(gateway, '100', { baseHash: graphHash(before), text: 'note1 onLoad', dryRun: true });
    assert.equal(preview.success && preview.data!.noteChanged, true, JSON.stringify(preview));
});

test('compact text checks clock inputs, variable comparisons and repeated ports', () => {
    const ctx = context();
    assert.equal(textToNodes('a getvar lamp1 2/1 $R.power', ctx).nodes[0].props.dtype, 'boolean');
    for (const text of ['a sunrise +0 @91,1', 'a sunset -30 @1,..', 'a at 10:00:00 days=1,,2',
        'a vget $x include [1]', 'a vchange $x between 1', 'a onLoad -> b | output: c', '<<< note stray\n>>>']) {
        assert.throws(() => textToNodes(text, ctx), /第 1 行/, text);
    }
});

test('replacing a multi-input card retains ports used by untouched sources', () => {
    const ctx = context();
    const existing = textToNodes('s onLoad -> j.input2\nj signalOr', ctx).nodes;
    const replacement = textToNodes('j signalOr', ctx, existing).nodes;
    assert.deepEqual(replacement.map((v) => v.id), ['j']);
    assert.deepEqual(replacement[0].inputs, { input0: null, input1: null, input2: null });
});

test('紧凑文本按原生实现的上限检查端口编号，避免按错误编号分配大量输入', () => {
    const ctx = context();
    assert.throws(() => textToNodes('s onLoad -> j.input4096\nj signalOr', ctx), /端口编号/);
});

test('an empty or variable-only replacement cannot clear an existing rule', async () => {
    const { gateway, calls, current } = fakeGateway([n('a', 'onLoad', {})]);
    for (const text of ['', '# empty', 'var $R.acc number 0']) {
        const response = await putGraphText(gateway, '100', { baseHash: graphHash(current()), text });
        assert.equal(response.success, false);
        assert.match(response.error, /没有节点/);
    }
    assert.ok(!calls.some(({ method }) => method === 'setGraph' || method === 'createVar'));
});

test('reading layout and renaming a legacy rule do not synthesize missing positions or fields', async () => {
    const nodes = [n('start', 'onLoad', { cfg: {} })];
    const { gateway, current } = fakeGateway(nodes);
    const layout = await checkGraphLayout(gateway, '100');
    assert.deepEqual(layout.success && layout.data!.missingPositions, ['start']);
    assert.deepEqual(layout.success && layout.data!.placed, []);
    const result = await patchGraphV2(gateway, '100', { baseHash: graphHash(nodes), name: 'Renamed' });
    assert.equal(result.success, true);
    assert.deepEqual(current(), nodes);
});

test('concurrent patch and full text replacement with the same base cannot overwrite each other', async () => {
    const nodes = [n('start', 'onLoad', { cfg: { name: 'onLoad', version: 1, pos: { x: 10, y: 10 } } })];
    const { gateway, calls, current } = fakeGateway(nodes);
    const baseHash = graphHash(nodes);
    const [first, second] = await Promise.all([
        patchGraphV2(gateway, '100', { baseHash, add: 'wait delay 1s' }),
        putGraphText(gateway, '100', { baseHash, text: 'start onLoad\nother delay 2s' }),
    ]);
    assert.equal(first.success, true, JSON.stringify(first));
    assert.match(second.success ? '' : second.error, /hash 不一致/);
    assert.equal(calls.filter((call) => call.method === 'setGraph').length, 1);
    const text = 'wait delay 1s\nstart onLoad';
    const reordered = await putGraphText(gateway, '100', { baseHash: graphHash(current()), text });
    assert.equal(reordered.success, true, JSON.stringify(reordered));
    assert.deepEqual(current().map((node) => node.id), ['wait', 'start']);
});
