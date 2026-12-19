// Compile schema declarations without importing application modules, constructing
// the server, reading draft storage, or running tool handlers. Run with Node 20+.
import { readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';
import { z } from 'zod';
import { zodToJsonSchema } from 'zod-to-json-schema';

const bindings = new Map([['z', z]]);
const methods = new Set(['string', 'number', 'boolean', 'literal', 'enum', 'record', 'object', 'array', 'union',
  'discriminatedUnion', 'unknown', 'int', 'positive', 'max', 'min', 'regex', 'trim', 'url', 'uuid',
  'default', 'describe', 'optional', 'passthrough', 'partial', 'extend']);

function schema(node) {
  if (ts.isStringLiteralLike(node)) return node.text;
  if (ts.isNumericLiteral(node)) return Number(node.text);
  if (node.kind === ts.SyntaxKind.TrueKeyword) return true;
  if (node.kind === ts.SyntaxKind.FalseKeyword) return false;
  if (ts.isRegularExpressionLiteral(node)) {
    const pattern = node.getText();
    if (pattern.endsWith('/')) return new RegExp(pattern.slice(1, -1));
  }
  if (ts.isIdentifier(node) && bindings.has(node.text)) return bindings.get(node.text);
  if (ts.isObjectLiteralExpression(node)) return Object.fromEntries(node.properties.map((prop) => {
    if (ts.isPropertyAssignment(prop)) return [prop.name.text, schema(prop.initializer)];
    if (ts.isShorthandPropertyAssignment(prop)) return [prop.name.text, schema(prop.name)];
    throw new Error(`Unsupported property: ${prop.getText()}`);
  }));
  if (ts.isArrayLiteralExpression(node)) return node.elements.map(schema);
  if (ts.isPropertyAccessExpression(node) && node.name.text === 'shape') return schema(node.expression).shape;
  if (ts.isCallExpression(node)) {
    if (node.expression.getText() === 'validationIssues' && !node.arguments.length) return schema(bindings.get('validationIssues'));
    if (ts.isPropertyAccessExpression(node.expression)) {
      const name = node.expression.name.text;
      if (methods.has(name)) {
        const target = schema(node.expression.expression);
        if (target === z || target instanceof z.ZodType) return target[name](...node.arguments.map(schema));
      }
    }
  }
  throw new Error(`Unsupported declaration: ${node.getText().slice(0, 90)}`);
}

function jsonSchema(declaration, pipeStrategy) {
  const result = zodToJsonSchema(declaration, { strictUnions: true, pipeStrategy });
  if (result.type !== 'object' || !result.properties) throw new Error('Expected an object schema');
  return result;
}

const tools = [];
for (const module of ['utils', 'tools/auth', 'tools/device', 'tools/graph', 'tools/variable', 'tools/misc']) {
  const url = new URL(`../../../src/mcp/${module}.ts`, import.meta.url);
  const source = ts.createSourceFile(fileURLToPath(url), readFileSync(url, 'utf8'), ts.ScriptTarget.Latest, true);
  for (const stmt of source.statements.filter(ts.isVariableStatement)) {
    for (const declaration of stmt.declarationList.declarations) {
      const name = declaration.name.text;
      if (['onlineTag', 'enableTag', 'CreateVariableInputSchema'].includes(name)) continue;
      const value = declaration.initializer;
      bindings.set(name, ts.isArrowFunction(value) ? value.body : schema(value));
    }
  }
  const visit = (node) => {
    if (ts.isCallExpression(node) && node.expression.getText() === 'server.registerTool') {
      const name = schema(node.arguments[0]);
      const { title, description, inputSchema, outputSchema, annotations } = schema(node.arguments[1]);
      tools.push({ name, title, description, inputSchema: jsonSchema(inputSchema, 'input'),
        annotations, execution: { taskSupport: 'forbidden' }, outputSchema: jsonSchema(outputSchema, 'output') });
      return;
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
}
if (tools.length !== 32 || new Set(tools.map(({ name }) => name)).size !== tools.length) throw new Error('Unexpected catalog');
const output = new URL('./catalog.json', import.meta.url);
const data = JSON.stringify({ tools }, null, 2) + '\n';
if (process.argv.includes('--write')) writeFileSync(output, data, { flag: 'wx' });
else if (readFileSync(output, 'utf8').replaceAll('\r\n', '\n') !== data) throw new Error('Catalog differs; review the reference revision.');
console.log(`${tools.length} declarations, ${Buffer.byteLength(data)} UTF-8 bytes`);
