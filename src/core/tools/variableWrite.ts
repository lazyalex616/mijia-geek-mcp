import type { GatewayClient } from '../gateway/client';
import type { ToolError, Variable } from '../types';
import type { GraphNode } from '../types/graph';
import type { RuleTextVariable } from './ruleText';
import { scanGraphs } from './gatewayCache';
import { requireSettled, scopeKey, sendOnce, UnknownWrite, variableKey } from './writeSafety';

type Ref = Pick<RuleTextVariable, 'id' | 'scope'>;

export async function readScopes(gateway: GatewayClient): Promise<Set<string>> {
    const response = await gateway.callApi<{ scopes: string[] } | string[]>('getVarScopeList', {}, 10000);
    const scopes = Array.isArray(response) ? response : response?.scopes;
    if (!Array.isArray(scopes) || scopes.some((scope) => typeof scope !== 'string' || !scope)) throw new Error('无法确认变量作用域列表');
    return new Set(scopes);
}

/** A malformed or unavailable list is not evidence that a variable is absent. */
export async function readVariableMap(gateway: GatewayClient, scope: string): Promise<Map<string, Variable>> {
    const result = await gateway.callApi<Variable[] | Record<string, Variable>>('getVarList', { scope }, 10000);
    if (!result || typeof result !== 'object') throw new Error(`变量表 ${scope} 不完整`);
    const items = Array.isArray(result) ? result.map((v) => [v?.id, v] as const) : Object.entries(result);
    const vars = new Map<string, Variable>();
    for (const [id, v] of items) {
        if (typeof id !== 'string' || !id.trim() || (v?.id !== undefined && v.id !== id) || (v?.scope !== undefined && v.scope !== scope)
            || (v?.type !== 'number' && v?.type !== 'string') || vars.has(id)) throw new Error(`变量表 ${scope} 不完整`);
        vars.set(id, v);
    }
    return vars;
}

function matches(v: Variable | undefined, expected: RuleTextVariable): boolean {
    return v?.type === expected.type && v.value === expected.value && v.userData?.name === (expected.name?.trim() || expected.id);
}

export async function createOne(gateway: GatewayClient, v: RuleTextVariable, related: string[] = []): Promise<boolean> {
    const { scope, id, type, value } = v;
    return sendOnce(gateway, 'createVar', { scope, id, type, value, userData: { name: v.name?.trim() || id } }, {
        label: `创建变量 ${scope}/${id}`, keys: [...related, variableKey(v), scopeKey(scope)],
        confirm: async (client) => matches((await readVariableMap(client, scope)).get(id), v),
    });
}

export async function deleteOne(gateway: GatewayClient, v: Ref, related: string[] = []): Promise<void> {
    const { scope, id } = v;
    await sendOnce(gateway, 'deleteVar', { scope, id }, {
        label: `删除变量 ${scope}/${id}`, keys: [...related, variableKey(v), scopeKey(scope)],
        confirm: async (client) => !(await readVariableMap(client, scope)).has(id),
    });
}

/** 扩展字段也可能引用变量。删除检查和未确认写入使用相同的依赖集，不推断未知字段的类型。 */
export function graphDependencies(nodes: GraphNode[]): Set<string> {
    const keys = new Set<string>();
    const visit = (value: unknown): void => {
        if (!value || typeof value !== 'object') return;
        const { scope, id } = value as Record<string, unknown>;
        if (typeof scope === 'string' && typeof id === 'string') keys.add(variableKey({ scope, id }));
        for (const item of Object.values(value)) visit(item);
    };
    for (const node of nodes) visit(node.props);
    return keys;
}

export async function checkReferences(gateway: GatewayClient, refs: Ref[], deletingGraph?: string): Promise<void> {
    if (!refs.length) return;
    const scanned = (await scanGraphs(gateway, { fresh: true })).filter((row) => row.summary.id !== deletingGraph);
    const unreadable = scanned.filter((item) => !item.nodes).map((item) => item.summary.id);
    if (unreadable.length) throw new Error(`读取规则失败: ${unreadable.join(', ')}`);
    const references = new Map(refs.map((ref) => [variableKey(ref), [] as string[]]));
    for (const item of scanned) {
        for (const key of graphDependencies(item.nodes!)) references.get(key)?.push(item.summary.id);
    }
    for (const { scope, id } of refs) {
        const hits = references.get(variableKey({ scope, id }))!;
        if (hits.length) throw new Error(`变量 ${scope}/${id} 仍被规则引用: ${hits.join(', ')}`);
    }
}

/** Keep positive acknowledgments separate from matches discovered after a lost reply. */
export class VariableBatch {
    readonly created: RuleTextVariable[] = [];
    readonly observed: RuleTextVariable[] = [];

    constructor(private readonly gateway: GatewayClient, private readonly related: string[]) {}

    async apply(variables: RuleTextVariable[]): Promise<void> {
        await requireSettled(this.gateway, variables.flatMap((v) => [variableKey(v), scopeKey(v.scope)]));
        const results = await Promise.allSettled(variables.map((v) => createOne(this.gateway, v, this.related)));
        const errors: string[] = [];
        let unknown = false;
        results.forEach((result, index) => {
            const v = variables[index];
            if (result.status === 'fulfilled') (result.value ? this.created : this.observed).push(v);
            else {
                unknown ||= result.reason instanceof UnknownWrite;
                errors.push(`${v.scope}/${v.id}: ${result.reason}`);
            }
        });
        if (errors.length) {
            const message = `创建变量失败: ${errors.join('；')}`;
            throw unknown ? new UnknownWrite(message) : new Error(message);
        }
    }

    async checkShellOwnership(scope: string): Promise<void> {
        if (this.observed.length) throw new Error('存在未经确认归属的变量');
        const current = await readVariableMap(this.gateway, scope);
        if (current.size !== this.created.length || !this.created.every((v) => matches(current.get(v.id), v))) {
            throw new Error('占位规则的变量已变化');
        }
        await checkReferences(this.gateway, this.created);
    }

    async failure(error: ToolError): Promise<ToolError> {
        const kept = [...this.observed];
        const failures: string[] = [];
        const owned = this.created;
        if (!error.outcome && owned.length) {
            try {
                await checkReferences(this.gateway, owned);
                const scopes = [...new Set(owned.map((v) => v.scope))];
                const current = new Map(await Promise.all(scopes.map(async (scope) => [scope, await readVariableMap(this.gateway, scope)] as const)));
                for (const v of owned) {
                    if (error.outcome === 'unknown') { kept.push(v); continue; }
                    if (!matches(current.get(v.scope)?.get(v.id), v)) { kept.push(v); continue; }
                    try { await deleteOne(this.gateway, v, this.related); }
                    catch (cause) {
                        failures.push(`${v.scope}/${v.id}: ${String(cause)}`);
                        if (cause instanceof UnknownWrite) error = { ...error, outcome: 'unknown' };
                    }
                }
            } catch (cause) {
                kept.push(...owned);
                failures.push(String(cause));
            }
        } else kept.push(...owned);
        if (!kept.length && !failures.length) return error;
        const ids = kept.map(({ scope, id }) => `${scope}/${id}`).join('，');
        return { success: false, outcome: error.outcome ?? 'partial',
            error: `${error.error}${ids ? `；保留变量 ${ids}` : ''}${failures.length ? `；清理未确认: ${failures.join('；')}` : ''}` };
    }
}
