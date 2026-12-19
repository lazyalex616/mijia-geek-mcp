/**
 * Core - 变量工具
 */

import { GatewayClient } from '../gateway/client';
import type { Variable } from '../types';
import type { ToolResponse } from '../types';
import { checkReferences, createOne, deleteOne, readVariableMap } from './variableWrite';
import { graphKey, scopeKey, sendOnce, serializeWrite, variableKey, writeFailure } from './writeSafety';

/** type=number 时把数字字符串（如 "0"、"1.5"）转成数字；非数字字符串保持原样，由类型检查拒绝 */
export function coerceVariableValue(type: 'number' | 'string', value: number | string): number | string {
    if (type !== 'number' || typeof value !== 'string') return value;
    const trimmed = value.trim();
    if (!trimmed) return value;
    const number = Number(trimmed);
    return Number.isFinite(number) ? number : value;
}

export async function getVariables(gateway: GatewayClient, scope: string = 'global'): Promise<ToolResponse<Variable[]>> {
    try {
        const variables = await gateway.callApi<Variable[] | Record<string, Variable>>('getVarList', { scope }, 10000);
        const data = Array.isArray(variables)
            ? variables
            : Object.entries(variables || {}).map(([id, variable]) => ({ ...variable, id, scope }));
        return { success: true, data };
    } catch (error) {
        return { success: false, error: `获取变量列表失败: ${error}` };
    }
}

function keys(id: string, scope = 'global'): string[] {
    return [variableKey({ id, scope }), scopeKey(scope), ...(scope.startsWith('R') ? [graphKey(scope.slice(1))] : [])];
}

// 写值不改变变量的存在与类型：只与同一个变量的操作互斥，不暂停整个作用域或规则
export const setVariable = serializeWrite(async (gateway: GatewayClient, id: string, value: string | number, scope: string = 'global'): Promise<ToolResponse> => {
    try {
        await sendOnce(gateway, 'setVarValue', { scope, id, value }, {
            label: `设置变量 ${scope}/${id}`, keys: [variableKey({ id, scope })],
            confirm: async (client) => (await client.callApi<{ value: unknown }>('getVarValue', { scope, id }, 10000))?.value === value,
            // 规则可能随时改写这个值，之后只要变量仍在就放行
            settle: async (client) => (await readVariableMap(client, scope)).has(id),
        });
        return { success: true, message: `变量 ${id} 已更新为 ${value}` };
    } catch (error) {
        return writeFailure(error, '设置变量值失败: ');
    }
}, (...[id, , scope = 'global']) => [variableKey({ id, scope })]);

/**
 * 创建变量。
 * 注意：网关要求 id 必须是纯字母数字（不能含下划线/连字符），否则返回 "Invalid id format"。
 */
export const createVariable = serializeWrite(async (
    gateway: GatewayClient,
    id: string,
    type: 'number' | 'string',
    value: number | string,
    name?: string,
    scope: string = 'global'
): Promise<ToolResponse> => {
    try {
        await createOne(gateway, { scope, id, type, value, name });
        return { success: true, message: `变量 ${id} 创建成功` };
    } catch (error) {
        return writeFailure(error, '创建变量失败: ');
    }
}, (...[id, , , , scope]) => keys(id, scope));

export const deleteVariable = serializeWrite(async (gateway: GatewayClient, id: string, scope: string = 'global'): Promise<ToolResponse> => {
    try {
        await checkReferences(gateway, [{ scope, id }]);
        await deleteOne(gateway, { scope, id });
        return { success: true, message: `变量 ${id} 删除成功` };
    } catch (error) {
        return writeFailure(error, '删除变量失败: ');
    }
}, keys);

export async function getVariableValue(gateway: GatewayClient, id: string, scope: string = 'global'): Promise<ToolResponse> {
    try {
        const result = await gateway.callApi<{ value: string | number }>('getVarValue', { scope, id }, 10000);
        return { success: true, data: { id, scope, value: result.value } };
    } catch (error) {
        return { success: false, error: `获取变量值失败: ${error}` };
    }
}

export async function getVariableConfig(gateway: GatewayClient, id: string, scope: string = 'global'): Promise<ToolResponse> {
    try {
        const config = await gateway.callApi('getVarConfig', { scope, id }, 10000);
        return { success: true, data: { id, scope, config } };
    } catch (error) {
        return { success: false, error: `获取变量配置失败: ${error}` };
    }
}
