import assert from 'node:assert/strict';
import test from 'node:test';
import { checkPreview, formatRuleFile, listedRuleIds, parseRuleFile, pulledRuleFile, requireCallable, requireRevision } from '../../scripts/rule-file.mjs';

const text = '<<< note\n# id: 900\n# name: example\n# base: 0123456789abcdef\n>>>\na onLoad';
const rule = { id: '123', name: 'Example', enable: true, hash: '1111111111111111', text };

test('pull rejects incomplete inventories before writing any files', () => {
  assert.deepEqual(listedRuleIds({ count: 1, graphs: [rule] }), [rule.id]);
  for (const data of [{ count: 2, graphs: [rule] }, { count: 1, graphs: [rule], truncated: true },
    { count: 2, graphs: [rule, rule] }, { count: 2, graphs: [rule, {}] }]) assert.throws(() => listedRuleIds(data));
});

test('previews validate both revisions and rule IDs, bodies cannot inject missing headers', () => {
  const previous = { id: rule.id, baseLayoutHash: rule.hash };
  const reply = { graphId: rule.id, hash: rule.hash, layoutHash: rule.hash };
  assert.doesNotThrow(() => checkPreview(reply, previous));
  for (const patch of [{ id: 'other' }, { layoutHash: undefined }, { layoutHash: 'bad' }, { truncated: true }]) {
    assert.throws(() => checkPreview({ ...reply, ...patch }, previous));
  }
  for (const header of ['# enable: false', '# layout: 1111111111111111']) {
    assert.throws(() => formatRuleFile({ ...rule, enable: undefined, text: header + '\na onLoad' }), /文件头/);
  }
});

test('direct calls cannot send unversioned rule edits to a legacy server', () => {
  for (const name of ['patch_graph', 'put_graph_text', 'update_graph', 'toggle_graph', 'delete_graph']) {
    assert.throws(() => requireRevision(`mijia_${name}`, { id: rule.id }), /baseHash/);
    assert.doesNotThrow(() => requireRevision(`mijia_${name}`, { id: rule.id, baseHash: rule.hash }));
  }
  assert.throws(() => requireRevision('mijia_patch_graph', { baseHash: rule.hash, layout: { mode: 'full' } }), /baseLayoutHash/);
  assert.doesNotThrow(() => requireRevision('mijia_get_graph', { id: rule.id }));
});

test('only explicit moves need a layout revision on the client', () => {
  const pos = { x: 1, y: 2 };
  const baseHash = rule.hash;
  assert.throws(() => requireRevision('mijia_patch_graph', { baseHash, merge: [{ id: 'a', cfg: { pos } }] }), /baseLayoutHash/);
  assert.throws(() => requireRevision('mijia_patch_graph', { baseHash, positions: { a: pos } }), /baseLayoutHash/);
  // Full nodes and upserts carry saved positions; the server decides whether any of them moved.
  assert.doesNotThrow(() => requireRevision('mijia_update_graph', { baseHash, nodes: [{ id: 'a', cfg: { pos } }] }));
  assert.doesNotThrow(() => requireRevision('mijia_patch_graph', { baseHash, upsert: [{ id: 'a', cfg: { pos } }], positions: {} }));
  assert.throws(() => requireRevision('mijia_update_graph', { baseHash, baseLayoutHash: 'bad', nodes: [] }), /baseLayoutHash/);
});

test('call refuses login and disconnect, which must stay inside an MCP client', () => {
  for (const name of ['mijia_auth', 'mijia_disconnect']) assert.throws(() => requireCallable(name), new RegExp(name));
  assert.doesNotThrow(() => requireCallable('mijia_get_graphs'));
});

test('pull refreshes headers but refuses to replace a different local body', () => {
  const pulled = parseRuleFile(formatRuleFile(rule), '123.rule');
  const moved = { ...rule, hash: '3333333333333333', layoutHash: '0000000011111111' };
  assert.match(pulledRuleFile(moved, pulled, '123.rule'), /# base: 3333333333333333\n# layout: 0000000011111111/);
  const edited = { ...pulled, text: `${text}\nb delay 1s` };
  assert.throws(() => pulledRuleFile(rule, edited, '123.rule'), /正文与网关不同/);
  assert.throws(() => pulledRuleFile({ ...rule, text: 'a onLoad' }, pulled, '123.rule'), /正文与网关不同/);
  assert.doesNotThrow(() => pulledRuleFile(rule, { id: '123' }, '123.rule'));
});

test('pull, push and a second push keep metadata and note content with either response shape', () => {
  const first = parseRuleFile('\uFEFF' + formatRuleFile(rule).replaceAll('\n', '\r\n'), '123.rule');
  const reply = { graphId: '123', hash: '2222222222222222', text };
  const second = parseRuleFile(formatRuleFile(reply, first), '123.rule');
  assert.deepEqual(second, { id: '123', name: 'Example', enable: 'true', baseHash: reply.hash, text });
  assert.match(formatRuleFile({ ...reply, name: 'Edited', enable: false }, second), /# name: Edited\n# enable: false/);
});

test('body text cannot supply missing metadata and incomplete receipts cannot replace the file', () => {
  assert.throws(() => parseRuleFile(text, '123.rule'));
  assert.throws(() => parseRuleFile(formatRuleFile(rule).replace('# id: 123', '# id: undefined'), 'bad.rule'));
  assert.throws(() => formatRuleFile({ graphId: '123', truncated: true }, rule));
  assert.throws(() => formatRuleFile({ ...rule, id: '900' }, rule));
  for (const text of ['', '# comment', 'var $only number 1', '# id: 900\na onLoad']) {
    assert.throws(() => formatRuleFile({ ...rule, text }));
  }
  for (const id of ['../demo', 'nested/demo', 'C:drive', 'undefined']) assert.throws(() => formatRuleFile({ ...rule, id }));
  for (const line of ['  # id: 123', '# name: ambiguous', '# enable: broken']) {
    assert.throws(() => parseRuleFile(`${line}\n${formatRuleFile(rule)}`, 'bad.rule'));
  }
});

test('both revisions survive a file update and a malformed header is never repaired by guessing', () => {
  const layoutHash = '0000000011111111';
  const file = formatRuleFile({ ...rule, layoutHash });
  const previous = parseRuleFile(file, '123.rule');
  assert.equal(previous.baseLayoutHash, layoutHash);
  const next = formatRuleFile({ ...rule, layoutHash: 'abcde00000000000' }, previous);
  assert.equal(parseRuleFile(next, '123.rule').baseLayoutHash, 'abcde00000000000');
  assert.throws(() => formatRuleFile(rule, previous));
  for (const line of ['# base:', '# layout: invalid', '# base: 1111111111111111']) {
    assert.throws(() => parseRuleFile(`${line}\n${file}`, '123.rule'));
  }
});
