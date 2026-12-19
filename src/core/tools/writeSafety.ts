import { GatewayRejection, type GatewayClient } from '../gateway/client';
import type { ToolError, ToolResponse } from '../types';

interface PendingWrite {
    keys: string[];
    label: string;
    confirm: (gateway: GatewayClient) => Promise<boolean>;
    /** A later check may release a non-structural write without proving its result, e.g. a variable value. */
    settle?: (gateway: GatewayClient) => Promise<boolean>;
}

export class UnknownWrite extends Error {}
class ReconciledWrite extends Error {}

export function writeFailure(error: unknown, prefix = ''): ToolError {
    return { success: false, error: `${prefix}${error instanceof Error ? error.message : String(error)}`,
        ...(error instanceof UnknownWrite ? { outcome: 'unknown' } : error instanceof ReconciledWrite ? { outcome: 'reconciled' } : {}) };
}

export function graphKey(id: string): string { return `graph:${id}`; }
export function variableKey({ scope, id }: { scope: string; id: string }): string { return `variable:${scope}/${id}`; }
export function scopeKey(scope: string): string { return `scope:${scope}`; }

/** The same manager reuses this state when reconnecting to the same endpoint. */
export class WriteState {
    tail = Promise.resolve();
    readonly pending = new Set<PendingWrite>();
}

const states = new WeakMap<object, WriteState>();
const retired = new WeakSet<object>();

/** 切换连接时拒绝尚未开始的旧请求，等待已开始的操作完成回执处理。 */
export function retireWriter(client: object): Promise<void> {
    retired.add(client);
    return states.get(client)?.tail ?? Promise.resolve();
}

export function bindWriteState(client: object, state: WriteState): void {
    states.set(client, state);
}

function stateOf(gateway: GatewayClient): WriteState {
    let state = states.get(gateway);
    if (!state) {
        state = new WriteState();
        bindWriteState(gateway, state);
    }
    return state;
}

/** Only mutations join this queue. The pinned client is never swapped mid-write. */
export function serializeWrite<Args extends unknown[], T>(
    operation: (gateway: GatewayClient, ...args: Args) => Promise<ToolResponse<T>>,
    resources: (...args: NoInfer<Args>) => string[]
): typeof operation {
    return (gateway, ...args) => {
        const state = stateOf(gateway);
        const result = state.tail.then(async () => {
            if (retired.has(gateway)) throw new Error('网关连接已切换，本次未写入，请重新读取状态');
            await requireSettled(gateway, resources(...args));
            return operation(gateway, ...args);
        }).catch((error) => writeFailure(error));
        state.tail = result.then(() => undefined);
        return result;
    };
}

async function passes(gateway: GatewayClient, check: PendingWrite['confirm']): Promise<boolean> {
    try { return await check(gateway); } catch { return false; }
}

async function confirmed(gateway: GatewayClient, write: PendingWrite): Promise<boolean> {
    return passes(gateway, write.confirm);
}

/** A failed read, a mismatch or an old snapshot never authorizes another write. */
export async function requireSettled(gateway: GatewayClient, keys: string[], resume = false): Promise<void> {
    const pending = stateOf(gateway).pending;
    if (!pending.size) return;
    const wanted = new Set(keys);
    for (const write of pending) {
        if (!write.keys.some((key) => wanted.has(key))) continue;
        const exact = await confirmed(gateway, write);
        if (!exact && !(write.settle && await passes(gateway, write.settle))) {
            throw new UnknownWrite(`${write.label} 状态未知，相关写入已暂停。请先回读原网关核对，不要重复提交`);
        }
        pending.delete(write);
        // A retried create may have a different generated ID. Do not dispatch it.
        if (!resume) {
            throw new ReconciledWrite(exact
                ? `回读已确认上次操作：${write.label}。本次未写入，请核对规则和变量后再操作`
                : `${write.label} 的结果仍无法确认，但目标仍存在且不影响规则结构，已解除暂停。本次未写入，请核对后再操作`);
        }
    }
}

/** True means the hub acknowledged this request. Read-back proves state, not ownership. */
export async function sendOnce(gateway: GatewayClient, method: string, params: Record<string, unknown>, write: PendingWrite): Promise<boolean> {
    try {
        await gateway.callApi(method, params, 10000);
        return true;
    } catch (error) {
        if (error instanceof GatewayRejection) throw error;
        if (await confirmed(gateway, write)) return false;
        stateOf(gateway).pending.add(write);
        throw new UnknownWrite(`${write.label} 状态未知，相关写入已暂停。请先回读原网关核对，不要重复提交或清理：${String(error)}`);
    }
}
