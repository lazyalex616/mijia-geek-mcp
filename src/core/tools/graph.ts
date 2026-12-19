/**
 * Core - 规则工具
 */

import { GatewayClient } from '../gateway/client';
import { createHash, randomInt } from 'node:crypto';
import { isDeepStrictEqual } from 'node:util';
import type { Graph, GraphBase, GraphNode, GraphSummary, CreateGraphInput, UpdateGraphInput, DeviceUsageNode, DeviceUsageReport, DeviceUsage } from '../types/graph';
import type { ToolResponse, Variable } from '../types';
import { validateGraph } from './base';
import { arrangeNodes, type LayoutMode, type LayoutReport, type LayoutResult } from './layout';
import { validateGraphCapabilitiesWithGateway, validateGraphVariablesWithGateway, variableReferences } from './capabilityValidation';
import { getDeviceList, getDeviceListFor, invalidateGraph, readGraphList, scanGraphs } from './gatewayCache';
import { canonicalize, positionChangedIds, staleError } from './graphHash';
import { checkReferences, readScopes, readVariableMap, VariableBatch } from './variableWrite';
import { graphKey, requireSettled, scopeKey, sendOnce, serializeWrite, UnknownWrite, variableKey, writeFailure } from './writeSafety';
import type { RuleTextVariable } from './ruleText';

export function serializeGraphWrite<Args extends unknown[], T>(
    operation: (gateway: GatewayClient, id: string, ...args: Args) => Promise<ToolResponse<T>>
): typeof operation {
    return serializeWrite<[string, ...Args], T>(operation, (...[id]) => [graphKey(id), scopeKey(`R${id}`)]);
}

function nextGraphId(): string {
    return String(randomInt(1_000_000_000_000, 10_000_000_000_000));
}

function replaceRuleScope(value: unknown, scope: string): unknown {
    if (Array.isArray(value)) return value.map((item) => replaceRuleScope(item, scope));
    if (!value || typeof value !== 'object') return value;
    return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, key === 'scope' && item === 'rule' ? scope : replaceRuleScope(item, scope)]));
}

function isSetupShell(graph: Graph, listedEnable?: boolean): boolean {
    if ((graph.cfg?.enable ?? listedEnable) !== false || listedEnable === true || graph.nodes.length !== 1) return false;
    const node = graph.nodes[0];
    return node.id === 'setup'
        && node.type === 'onLoad'
        && node.cfg?.name === 'onLoad'
        && Object.keys(node.props || {}).length === 0
        && Object.keys(node.inputs || {}).length === 0
        && JSON.stringify(node.outputs) === JSON.stringify({ output: [] });
}

function validateVariableDefinitions(variables: NonNullable<CreateGraphInput['variables']>): string | undefined {
    const ids = new Set<string>();
    for (const variable of variables) {
        if (!/^[a-zA-Z0-9]+$/.test(variable.id)) return `变量 ID ${variable.id} 必须是纯字母数字`;
        if (ids.has(variable.id)) return `变量 ID ${variable.id} 重复`;
        if (typeof variable.value !== variable.type) return `变量 ${variable.id} 的初始值类型必须是 ${variable.type}`;
        if (variable.name !== undefined && !variable.name.trim()) return `变量 ${variable.id} 的显示名称不能为空`;
        ids.add(variable.id);
    }
    return undefined;
}

async function deleteGraphConfirmed(gateway: GatewayClient, id: string): Promise<void> {
    invalidateGraph(gateway, id);
    try {
        await sendOnce(gateway, 'deleteGraph', { id }, {
            keys: [graphKey(id), scopeKey(`R${id}`)], label: `删除规则 ${id}`,
            confirm: async (client) => !(await readGraphList(client)).some((entry) => entry.id === id),
        });
    } finally { invalidateGraph(gateway, id); }
}

export async function getGraphs(gateway: GatewayClient): Promise<ToolResponse<GraphSummary[]>> {
    try {
        const graphList = await readGraphList(gateway);
        return {
            success: true,
            data: graphList.map((graph) => ({
                id: graph.id,
                name: graph.userData?.name || graph.id,
                enable: graph.enable ?? false,
                createTime: graph.createTime,
                updateTime: graph.userData?.lastUpdateTime,
            })),
        };
    } catch (error) {
        return { success: false, error: `获取规则列表失败: ${error}` };
    }
}

export async function getGraph(gateway: GatewayClient, id: string): Promise<ToolResponse<Graph>> {
    try {
        // 网关的 getGraph 只返回 {id, nodes}，名称与启用状态在规则列表里；两次请求同时发
        const [graph, graphList] = await Promise.all([
            gateway.callApi<Graph>('getGraph', { id }, 10000),
            readGraphList(gateway),
        ]);
        const info = graphList.find((item) => item.id === id);
        if (!info) return { success: false, error: `规则列表中找不到规则 ${id}` };
        if (!Array.isArray(graph?.nodes) || (graph.id !== undefined && graph.id !== id) || graph.nodes.some((node) => !node || typeof node.id !== 'string' || !node.id.trim())
            || new Set(graph.nodes.map((node) => node.id)).size !== graph.nodes.length
            || (graph.cfg !== undefined && (!graph.cfg || typeof graph.cfg !== 'object' || Array.isArray(graph.cfg)))
            || (graph.cfg?.id !== undefined && graph.cfg.id !== id)
            || (graph.cfg?.enable !== undefined && info.enable !== undefined && graph.cfg.enable !== info.enable)
            || (graph.cfg?.uiType !== undefined && info.uiType !== undefined && graph.cfg.uiType !== info.uiType)
            || [graph.cfg?.userData, info.userData].some((data) => data !== undefined && (!data || typeof data !== 'object' || Array.isArray(data)))) {
            return { success: false, error: `规则 ${id} 的详情不完整` };
        }
        const detail = graph.cfg?.userData;
        if (detail && Object.entries(info.userData ?? {}).some(([key, value]) => Object.hasOwn(detail, key)
            && !isDeepStrictEqual(value, Reflect.get(detail, key)))) {
            return { success: false, error: `规则 ${id} 在读取期间发生变化，请重新读取` };
        }
        const userData = { ...info.userData, ...graph.cfg?.userData };
        const enable = graph.cfg?.enable ?? info.enable;
        if (typeof enable !== 'boolean') return { success: false, error: `无法确认规则 ${id} 的启用状态` };
        // 网关没给的 transform 等元数据不补默认值，保存时原样写回
        const cfg = {
            ...graph.cfg, id,
            enable,
            uiType: graph.cfg?.uiType ?? info.uiType ?? 'graph',
            userData: {
                ...userData,
                name: userData.name || id,
                lastUpdateTime: userData.lastUpdateTime ?? 0,
            },
        };
        return { success: true, data: { ...graph, id, cfg } };
    } catch (error) {
        return { success: false, error: `获取规则详情失败: ${error}` };
    }
}

function fingerprint(value: unknown): string {
    return createHash('sha256').update(JSON.stringify(canonicalize(value))).digest('hex');
}

// Compare the entire candidate, including layout, title and enabled state. Only the
// server-maintained timestamp may differ when confirming a lost acknowledgment.
function savedFingerprint(graph: Graph): string {
    const { lastUpdateTime: _time, ...userData } = graph.cfg.userData;
    return fingerprint({ id: graph.id, nodes: graph.nodes, cfg: { ...graph.cfg, userData } });
}

/** Rule saves depend on the referenced variables, not on every variable in their scopes. */
export function graphDependencies(nodes: GraphNode[]): string[] {
    return variableReferences(nodes).map(variableKey);
}

/** Only cards absent from the saved rule get default metadata; saved cards are written back as read. */
export function normalizeNewNodes(existing: GraphNode[], nodes: GraphNode[]): GraphNode[] {
    const known = new Set(existing.map((node) => node.id));
    return nodes.map((node) => known.has(node.id) ? node : {
        ...node,
        cfg: {
            ...node.cfg,
            name: node.cfg?.name || node.type,
            version: node.cfg?.version ?? 1,
        },
        props: node.props || {},
    });
}

/** Scope cleanup compares identities only; enabled rules may keep changing the values. */
function variableIdentities(variables: Map<string, Variable>): string {
    return fingerprint(Object.fromEntries([...variables].map(([id, v]) => [id, { type: v.type, name: v.userData?.name }])));
}

export async function checkSnapshot(gateway: GatewayClient, existing: Graph, placeholder = false): Promise<void> {
    const current = await getGraph(gateway, existing.id);
    if (!current.success) throw new Error(current.error);
    const compare = placeholder ? savedFingerprint : fingerprint;
    if (compare(current.data!) !== compare(existing)) throw new Error(`规则 ${existing.id} 在校验期间已变化，请重新读取后再改`);
}

async function confirmVariables(client: GatewayClient, nodes: GraphNode[], vars: RuleTextVariable[]): Promise<boolean> {
    const groups = new Map<string, Map<string, string | undefined>>();
    for (const { id, scope, expectedType } of [...variableReferences(nodes), ...vars.map((v) => ({ ...v, expectedType: v.type }))]) {
        const group = groups.get(scope) ?? new Map<string, string | undefined>();
        group.set(id, expectedType ?? group.get(id));
        groups.set(scope, group);
    }
    const checks = await Promise.all([...groups].map(async ([scope, expected]) => {
        const items = await readVariableMap(client, scope);
        return [...expected].every(([id, type]) => items.has(id) && (!type || type === items.get(id)?.type));
    }));
    return checks.every(Boolean);
}

async function saveGraph(gateway: GatewayClient, graph: Graph, variables: RuleTextVariable[] = [], related: string[] = [], toggle = false): Promise<boolean> {
    const { id, cfg } = graph;
    const expected = savedFingerprint(graph);
    const keys = [graphKey(id), ...related, ...graphDependencies(graph.nodes), ...variables.map(variableKey)];
    await requireSettled(gateway, keys);
    invalidateGraph(gateway, id);
    try {
        return await sendOnce(gateway, toggle ? 'changeGraphConfig' : 'setGraph', toggle ? { id, enable: cfg.enable, userData: cfg.userData } : { ...graph }, {
            label: `保存规则 ${id}`, keys,
            confirm: async (client) => {
                const result = await getGraph(client, id);
                return result.success && savedFingerprint(result.data!) === expected && await confirmVariables(client, result.data!.nodes, variables);
            },
        });
    } finally { invalidateGraph(gateway, id); }
}

function creationKey(input: CreateGraphInput): string {
    return input.graphId ? graphKey(input.graphId) : `create:${fingerprint(input)}`;
}

async function requireFreeId(gateway: GatewayClient, id: string): Promise<void> {
    const [graphs, scopes] = await Promise.all([readGraphList(gateway), readScopes(gateway)]);
    if (graphs.some((graph) => graph.id === id) || scopes.has(`R${id}`)) throw new Error(`规则 ID ${id} 或其作用域已被占用`);
}

export const createGraph = serializeWrite(async (gateway: GatewayClient, input: CreateGraphInput): Promise<ToolResponse<{ graphId: string; warnings?: string[] }>> => {
    let graphId = input.graphId || nextGraphId();
    const variables = input.variables || [];
    let ownedShell: Graph | undefined;
    let observedShell = false;
    let batch: VariableBatch | undefined;
    try {
        if (input.confirmOnly && !input.graphId) throw new UnknownWrite('未能确认草稿的原规则 ID，暂停提交');
        const [existingGraphs, existingScopes] = await Promise.all([readGraphList(gateway), readScopes(gateway)]);
        const existingIds = new Map(existingGraphs.map((graph) => [graph.id, graph]));
        while (!input.graphId && (existingIds.has(graphId) || existingScopes.has(`R${graphId}`))) graphId = nextGraphId();
        const variableScope = `R${graphId}`;
        const related = [graphKey(graphId), creationKey(input)];
        const declarations = variables.map((v) => ({ ...v, scope: variableScope }));
        batch = new VariableBatch(gateway, related);
        const definitionError = validateVariableDefinitions(variables);
        if (definitionError) return { success: false, error: definitionError };

        const processedNodes = input.nodes.map((node) => ({
            ...node,
            cfg: {
                ...node.cfg,
                name: (node.cfg as Record<string, unknown>)?.name || node.type,
                version: (node.cfg as Record<string, unknown>)?.version ?? 1,
            },
            props: replaceRuleScope(node.props || {}, variableScope) as Record<string, unknown>,
        }));

        processedNodes.splice(0, processedNodes.length, ...arrangeNodes(processedNodes).nodes as typeof processedNodes);

        const graph: Graph = {
            id: graphId,
            nodes: processedNodes,
            cfg: {
                id: graphId,
                enable: input.enable ?? true,
                uiType: 'graph',
                userData: {
                    name: input.name,
                    lastUpdateTime: Date.now(),
                    transform: { x: 0, y: 0, scale: 1, rotate: 0 },
                },
            },
        };

        const errors = validateGraph(graph);
        const errorList = errors.filter((e: { level: string }) => e.level === 'error');
        if (errorList.length > 0) {
            return {
                success: false,
                error: `规则校验失败（${errorList.length} 个错误）：${errorList.map((item) => `[${item.nodeId}] ${item.message}`).join('；')}`,
            };
        }
        // 警告不阻止创建，随结果返回
        const warnings = errors.filter((e) => e.level === 'warn').map((item) => `[${item.nodeId}] ${item.message}`);

        let resumed: Graph | undefined;
        await requireSettled(gateway, [...related, scopeKey(variableScope), ...graphDependencies(graph.nodes)], !!input.confirmOnly);
        if (input.graphId && existingIds.has(graphId)) {
            const existing = await getGraph(gateway, graphId);
            if (!existing.success) throw new UnknownWrite(`规则 ${graphId} 状态未知：${existing.error}`);
            resumed = existing.data!;
            if (savedFingerprint(resumed) === savedFingerprint(graph)) {
                if (!await confirmVariables(gateway, resumed.nodes, declarations)) throw new UnknownWrite(`规则 ${graphId} 已存在，变量状态未知，请先核对`);
                return { success: true, data: { graphId }, message: `已确认规则 ${graphId} 保存成功，未重复写入` };
            }
            if (!isSetupShell(resumed, existingIds.get(graphId)?.enable) || resumed.cfg.userData.name !== input.name) {
                return { success: false, error: `指定的规则 ID ${graphId} 已被其他规则占用` };
            }
        } else if (input.graphId && existingScopes.has(variableScope)) {
            return { success: false, error: `指定的规则作用域 ${variableScope} 已存在` };
        }
        if (input.confirmOnly) throw new UnknownWrite(`草稿的规则 ${graphId} 状态未知，未重新提交，请先核对原网关`);
        const deviceReport = await validateGraphCapabilitiesWithGateway(gateway, graph, { declaredVariables: declarations });
        if (!deviceReport.valid) return { success: false, error: `创建规则失败: 规则能力校验失败: ${deviceReport.errors.map((item) => item.message).join('；')}` };

        if (!resumed) await requireFreeId(gateway, graphId);
        let shell = resumed;
        if (variables.length > 0) {
            if (!resumed) {
                shell = {
                    ...graph,
                    nodes: [{ id: 'setup', type: 'onLoad', cfg: { name: 'onLoad', version: 1 }, props: {}, inputs: {}, outputs: { output: [] } }],
                    cfg: { ...graph.cfg, enable: false },
                };
                if (await saveGraph(gateway, shell, [], related)) ownedShell = shell;
                else observedShell = true;
            }
            const existingVariables = resumed && existingScopes.has(variableScope) ? await readVariableMap(gateway, variableScope) : new Map<string, { type: string }>();
            const toCreate: RuleTextVariable[] = [];
            for (const variable of declarations) {
                const existingVariable = existingVariables.get(variable.id);
                if (existingVariable) {
                    if (existingVariable.type !== variable.type) throw new Error(`变量 ${variable.id} 类型与草稿不一致`);
                    continue;
                }
                toCreate.push(variable);
            }
            await batch.apply(toCreate);
            const variableErrors = await validateGraphVariablesWithGateway(gateway, graph.nodes);
            if (variableErrors.length > 0) throw new Error(`规则能力校验失败: ${variableErrors.map((item) => item.message).join('；')}`);
        }
        if (shell) await checkSnapshot(gateway, shell, true);
        await saveGraph(gateway, graph, declarations, related);

        return { success: true, data: { graphId, ...(warnings.length ? { warnings } : {}) }, message: `规则 "${input.name}" 创建成功` };
    } catch (error) {
        const failure = writeFailure(error, `创建规则 ${graphId} 失败: `);
        if (observedShell) {
            failure.outcome ??= 'partial';
            failure.error += `；回读确认占位规则 ${graphId} 存在，但未确认归属，已保留`;
        }
        if (!failure.outcome && ownedShell && batch) {
            try {
                await batch.checkShellOwnership(`R${graphId}`);
                await checkSnapshot(gateway, ownedShell, true);
                await deleteGraphConfirmed(gateway, graphId);
            } catch (cleanupError) {
                // 外壳未清理时不补偿任何变量，但仍列出全部保留的变量
                failure.outcome = cleanupError instanceof UnknownWrite ? 'unknown' : 'partial';
                failure.error += `；无法确认已清理占位规则 ${graphId}，保留作用域 R${graphId}：${cleanupError}`;
            }
        }
        return batch ? batch.failure(failure) : failure;
    }
}, () => []);

export const updateGraph = serializeGraphWrite(async (gateway: GatewayClient, id: string, input: UpdateGraphInput): Promise<ToolResponse> => {
    const current = await getGraph(gateway, id);
    if (!current.success) return current;
    return writeGraphNodes(gateway, id, current.data!, input);
});

/** All update paths use the same metadata resolved by getGraph. */
export async function writeGraphNodes(
    gateway: GatewayClient,
    id: string,
    existing: Graph,
    input: UpdateGraphInput & { layout?: { mode?: LayoutMode; pinned?: string[] } },
    preparedLayout?: LayoutResult,
    declarations: RuleTextVariable[] = []
): Promise<ToolResponse<{ nodes: GraphNode[]; placedIds: string[]; layout?: LayoutReport }>> {
    try {
        if (id !== existing.id) return { success: false, error: '规则 ID 不一致' };
        const moving = !preparedLayout && input.nodes && positionChangedIds(existing.nodes, input.nodes.filter((node) => node.cfg?.pos !== undefined)).length > 0;
        const stale = staleError(existing.nodes, input, moving || input.layout?.mode === 'full');
        if (stale) return { success: false, error: stale };
        if (existing.nodes.length && input.nodes?.length === 0) return { success: false, error: '规则中没有剩余节点，已拒绝清空现有规则' };
        // Saved cards, and metadata-only updates, keep even old non-normalized metadata.
        // Copy each cfg because the layout pass below fills positions in place.
        const processedNodes = input.nodes
            ? normalizeNewNodes(existing.nodes, input.nodes).map((node) => node.cfg ? { ...node, cfg: { ...node.cfg } } : node)
            : existing.nodes;

        let layout: LayoutReport | undefined;
        let placedIds: string[] = [];
        if (input.nodes && preparedLayout?.nodes === input.nodes) {
            // commitNodes has already positioned and checked this exact set of cards.
            placedIds = preparedLayout.placedIds;
            layout = preparedLayout.report;
        } else if (input.nodes) {
            // 已有卡片的坐标：调用方给出的优先，否则沿用网关上的；再交给布局引擎只摆放没有坐标的卡片
            const previous = new Map(existing.nodes.map((node) => [node.id, node]));
            for (const node of processedNodes) {
                const cfg = node.cfg as Record<string, unknown> | undefined;
                const old = previous.get(node.id);
                if (!old?.cfg || !cfg) continue;
                if ((!cfg.pos || typeof cfg.pos !== 'object') && old.cfg.pos && typeof old.cfg.pos === 'object') cfg.pos = old.cfg.pos;
                if (node.type === old.type && cfg.simplified === undefined && old.cfg.simplified !== undefined) cfg.simplified = old.cfg.simplified;
            }
            const arranged = input.layout?.mode === 'full'
                ? arrangeNodes(processedNodes, { mode: 'full', pinned: input.layout.pinned })
                : arrangeNodes(processedNodes);
            processedNodes.splice(0, processedNodes.length, ...arranged.nodes as typeof processedNodes);
            placedIds = arranged.placedIds;
            layout = arranged.report;
            // 碰撞复检：本次摆放的卡片不允许与任何卡片重叠（原有卡片之间的重叠属于既有布局，只报告不拦截）
            const placed = new Set([...placedIds, ...positionChangedIds(existing.nodes, processedNodes)]);
            const newOverlaps = layout.overlaps.filter(([a, b]) => placed.has(a) || placed.has(b));
            if (newOverlaps.length > 0) {
                return { success: false, error: `布局失败：新摆放的卡片与已有卡片重叠：${newOverlaps.slice(0, 10).map(([a, b]) => `${a}↔${b}`).join('，')}` };
            }
        }

        const graph = {
            id,
            nodes: processedNodes,
            cfg: {
                ...existing.cfg,
                id,
                enable: input.enable ?? existing.cfg.enable,
                userData: {
                    ...existing.cfg.userData,
                    name: input.name || existing.cfg.userData.name,
                    lastUpdateTime: Date.now(),
                },
            },
        };

        if (input.nodes) {
            const errors = validateGraph(graph);
            const errorList = errors.filter((e: { level: string }) => e.level === 'error');
            if (errorList.length > 0) {
                const details = errorList.slice(0, 10).map((item) => `[${item.nodeId}] ${item.message}`).join('；');
                return { success: false, error: `规则校验失败（${errorList.length} 个错误）：${details}${errorList.length > 10 ? '；…' : ''}` };
            }
            const capabilityReport = await validateGraphCapabilitiesWithGateway(gateway, graph);
            if (!capabilityReport.valid) return { success: false, error: `规则能力校验失败: ${capabilityReport.errors.map((item) => item.message).join('；')}` };
        }

        if (savedFingerprint(graph) === savedFingerprint(existing)) {
            return { success: true, message: '无变化', data: { nodes: existing.nodes, placedIds: [] } };
        }
        await checkSnapshot(gateway, existing);
        await saveGraph(gateway, graph, declarations, graphDependencies(existing.nodes));

        return { success: true, message: `规则 ${id} 更新成功`, data: { nodes: graph.nodes, placedIds, ...(layout ? { layout } : {}) } };
    } catch (error) {
        return writeFailure(error, '更新规则失败: ');
    }
}

export const deleteGraph = serializeGraphWrite(async (gateway: GatewayClient, id: string, base: GraphBase): Promise<ToolResponse> => {
    try {
        const current = await getGraph(gateway, id);
        if (!current.success) return current;
        const stale = staleError(current.data!.nodes, base);
        if (stale) return { success: false, error: stale };
        await requireSettled(gateway, graphDependencies(current.data!.nodes));
        const scope = `R${id}`;
        const hasRuleVariables = (await readScopes(gateway)).has(scope);
        const variables = hasRuleVariables ? await readVariableMap(gateway, scope) : new Map<string, Variable>();
        const refs = [...variables.keys()].map((variableId) => ({ scope, id: variableId }));
        await requireSettled(gateway, refs.map(variableKey));
        await checkReferences(gateway, refs, id);
        await checkSnapshot(gateway, current.data!);
        await deleteGraphConfirmed(gateway, id);
        if (!hasRuleVariables) return { success: true, message: `规则 ${id} 删除成功` };
        try {
            if ((await readGraphList(gateway)).some((entry) => entry.id === id)) throw new Error('规则 ID 仍在使用');
            if (!(await readScopes(gateway)).has(scope)) return { success: true, message: `规则 ${id} 及本规则变量已删除` };
            await checkReferences(gateway, refs);
            const remaining = await readVariableMap(gateway, scope);
            if (variableIdentities(remaining) !== variableIdentities(variables)) throw new Error('作用域已变化，停止清理');
            await sendOnce(gateway, 'deleteVar', { scope, all: true }, {
                label: `清理作用域 ${scope}`, keys: [graphKey(id), scopeKey(scope), ...refs.map(variableKey)],
                confirm: async (client) => !(await readScopes(client)).has(scope) || (await readVariableMap(client, scope)).size === 0,
            });
            return { success: true, message: `规则 ${id} 及本规则变量已删除` };
        } catch (cleanupError) {
            return { success: false, outcome: 'partial', error: `规则 ${id} 已删除，但变量作用域 ${scope} 清理失败或状态未知，不要重复删除规则: ${cleanupError}` };
        }
    } catch (error) {
        return writeFailure(error, '删除规则失败: ');
    }
});

export const toggleGraph = serializeGraphWrite(async (gateway: GatewayClient, id: string, enable: boolean, base: GraphBase): Promise<ToolResponse> => {
    try {
        const current = await getGraph(gateway, id);
        if (!current.success) return current;
        const graph = current.data!;
        const stale = staleError(graph.nodes, base);
        if (stale) return { success: false, error: stale };
        if (graph.cfg.enable === enable) return { success: true, message: '无变化' };
        const cfg = { ...graph.cfg, enable, userData: { ...graph.cfg.userData, lastUpdateTime: Date.now() } };
        await checkSnapshot(gateway, graph);
        await saveGraph(gateway, { ...graph, cfg }, [], [], true);

        return { success: true, message: `规则 ${id} 已${enable ? '启用' : '禁用'}` };
    } catch (error) {
        return writeFailure(error, '切换规则状态失败: ');
    }
});

// ==================== 设备引用扫描 ====================

/** 会携带 did 的节点类型 → 该设备在节点中扮演的角色 */
const DEVICE_NODE_ROLES: Record<string, DeviceUsageNode['role']> = {
    deviceInput: 'trigger',
    deviceInputSetVar: 'trigger',
    deviceGet: 'read',
    deviceGetSetVar: 'read',
    deviceOutput: 'write',
};

function nodeTarget(props: GraphNode['props']): string {
    const parts = (['siid', 'piid', 'eiid', 'aiid'] as const)
        .filter((key) => typeof props[key] === 'number')
        .map((key) => `${key}=${String(props[key])}`);
    return parts.join(' ') || '-';
}

/**
 * 扫描全部规则，找出引用了指定设备的规则与节点。
 * 传入的 did 即使已从网关设备表中删除也会照常扫描，用于排查残留引用。
 * 需要逐条拉取规则，规则较多时耗时数秒。
 */
export async function findDeviceUsage(
    gateway: GatewayClient,
    input: { dids?: string[]; query?: string }
): Promise<ToolResponse<DeviceUsageReport>> {
    const explicitDids = (input.dids || []).map((did) => did.trim()).filter(Boolean);
    const query = input.query?.trim().toLowerCase() || '';
    if (explicitDids.length === 0 && !query) {
        return { success: false, error: '必须提供 dids 或 query 之一' };
    }

    try {
        // 设备表与规则扫描互不依赖，同时进行；规则按更新时间缓存，只重读有变化的。指定的 did 不在缓存中时刷新设备表
        const [devList, scanned] = await Promise.all([explicitDids.length > 0 ? getDeviceListFor(gateway, explicitDids) : getDeviceList(gateway), scanGraphs(gateway)]);

        const targets = new Map<string, { name: string; found: boolean }>();
        for (const did of explicitDids) {
            const device = devList[did];
            targets.set(did, { name: device?.name || '(设备表中不存在)', found: Boolean(device) });
        }
        if (query) {
            for (const [did, device] of Object.entries(devList)) {
                const haystack = `${did} ${device.name} ${device.model} ${device.modelName} ${device.roomName}`.toLowerCase();
                if (haystack.includes(query)) targets.set(did, { name: device.name, found: true });
            }
        }
        if (targets.size === 0) {
            return { success: false, error: `没有匹配 "${input.query}" 的设备，请改用 mijia_get_devices 确认名称` };
        }

        const hits = new Map<string, DeviceUsage>();
        for (const [did, info] of targets) {
            hits.set(did, { did, name: info.name, found: info.found, nodeCount: 0, graphs: [] });
        }
        const orphanGraphs = new Map<string, string[]>();
        const unreadableGraphs: string[] = [];

        for (const { summary, nodes } of scanned) {
            const graphName = summary.userData?.name || summary.id;
            if (!nodes) {
                unreadableGraphs.push(summary.id);
                continue;
            }

            const perDevice = new Map<string, DeviceUsageNode[]>();
            for (const node of nodes) {
                const role = DEVICE_NODE_ROLES[node.type];
                const did = node.props?.did;
                if (!role || typeof did !== 'string') continue;
                if (!devList[did] && !orphanGraphs.has(did)) orphanGraphs.set(did, []);
                if (!devList[did]) {
                    const list = orphanGraphs.get(did)!;
                    if (!list.includes(graphName)) list.push(graphName);
                }
                if (!hits.has(did)) continue;
                if (!perDevice.has(did)) perDevice.set(did, []);
                perDevice.get(did)!.push({ nodeId: node.id, nodeType: node.type, role, target: nodeTarget(node.props) });
            }

            for (const [did, usageNodes] of perDevice) {
                const usage = hits.get(did)!;
                usage.nodeCount += usageNodes.length;
                usage.graphs.push({ graphId: summary.id, name: graphName, enable: summary.enable ?? false, nodes: usageNodes });
            }
        }

        return {
            success: true,
            data: {
                devices: [...hits.values()].sort((a, b) => b.nodeCount - a.nodeCount),
                orphans: [...orphanGraphs].map(([did, graphs]) => ({ did, graphs })),
                scannedGraphs: scanned.length,
                unreadableGraphs,
            },
        };
    } catch (error) {
        return { success: false, error: `扫描设备引用失败: ${error}` };
    }
}

