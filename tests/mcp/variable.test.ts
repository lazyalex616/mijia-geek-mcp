import assert from 'node:assert/strict';
import test from 'node:test';
import { coerceVariableValue } from '../../src/core/tools/variable';
import { CreateVariableInputSchema, CreateVariableToolInputSchema } from '../../src/mcp/tools/variable';

test('创建变量 Schema 校验 ID、类型和值', () => {
    assert.equal(CreateVariableInputSchema.safeParse({ id: 'valid123', type: 'number', value: 0 }).success, true);
    assert.equal(CreateVariableInputSchema.safeParse({ id: 'valid123', type: 'string', value: 'ready' }).success, true);
    assert.equal(CreateVariableInputSchema.safeParse({ id: 'invalid_id', type: 'number', value: 0 }).success, false);
    assert.equal(CreateVariableInputSchema.safeParse({ id: 'valid123', type: 'number', value: 'abc' }).success, false);
    assert.equal(CreateVariableInputSchema.safeParse({ id: 'valid123', type: 'number', value: '' }).success, false);
    assert.equal(CreateVariableInputSchema.safeParse({ id: 'valid123', type: 'string', value: 0 }).success, false);
    assert.equal(CreateVariableInputSchema.safeParse({ id: 'valid123', type: 'number', value: 0, name: '   ' }).success, false);
});

test('type=number 时数字字符串被转成数字，string 类型保持原样', () => {
    const parsed = CreateVariableInputSchema.safeParse({ id: 'valid123', type: 'number', value: ' 1.5 ' });
    assert.equal(parsed.success, true);
    assert.equal(parsed.success && parsed.data.value, 1.5);
    assert.equal(coerceVariableValue('number', '0'), 0);
    assert.equal(coerceVariableValue('number', 'Infinity'), 'Infinity');
    assert.equal(coerceVariableValue('string', '7'), '7');
});

test('创建变量 MCP 参数 Schema 保持可导出的对象结构，number 排在 string 前', () => {
    assert.equal(CreateVariableToolInputSchema instanceof Object, true);
    assert.deepEqual(Object.keys(CreateVariableToolInputSchema.shape), ['id', 'type', 'value', 'name', 'scope']);
    const options = (CreateVariableToolInputSchema.shape.value as unknown as { options: Array<{ _def: { typeName: string } }> }).options;
    assert.deepEqual(options.map((option) => option._def.typeName), ['ZodNumber', 'ZodString']);
});
