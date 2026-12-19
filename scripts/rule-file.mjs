// Only the leading comments are file metadata. Identical lines in a note belong to the rule.
export function validFileId(id) {
  return typeof id === 'string' && id !== 'undefined' && /^[A-Za-z0-9_-]+$/.test(id);
}

function hasBody(text) {
  return typeof text === 'string' && text.split(/\r?\n/).some(line => !/^(?:$|#|var\s+\$)/.test(line.trim()));
}

export function parseRuleFile(content, file) {
  const lines = content.replace(/^\uFEFF/, '').split(/\r?\n/);
  let i = 0;
  while (i < lines.length && /^\s*(?:#|$)/.test(lines[i])) i++;
  const fields = new Map();
  for (const line of lines.slice(0, i)) {
    const match = /^# (id|base|layout|name|enable):(.*)$/.exec(line.trim());
    if (!match) continue;
    const [, key, value] = match;
    if (fields.has(key)) throw new Error(`${file} 的 # ${key} 文件头重复`);
    fields.set(key, value.trim());
  }
  const id = fields.get('id');
  const baseHash = fields.get('base');
  const baseLayoutHash = fields.get('layout');
  if (!validFileId(id) || !validHash(baseHash)) {
    throw new Error(`${file} 的 # id 或 # base 文件头无效，请核对原始规则`);
  }
  if (fields.has('layout') && !validHash(baseLayoutHash)) throw new Error(`${file} 的 # layout 文件头无效`);
  if (fields.has('enable') && !['true', 'false'].includes(fields.get('enable'))) throw new Error(`${file} 的 # enable 文件头无效`);
  const text = lines.slice(i).join('\n').trimEnd();
  if (!hasBody(text)) throw new Error(`${file} 缺少规则节点，已取消写入`);
  return { id, baseHash, ...(baseLayoutHash ? { baseLayoutHash } : {}), name: fields.get('name'), enable: fields.get('enable'), text };
}

export function validHash(value) {
  return typeof value === 'string' && /^[0-9a-f]{16}$/.test(value);
}

export function listedRuleIds(data) {
  if (data?.truncated || !Array.isArray(data?.graphs) || data.count !== data.graphs.length) {
    throw new Error('规则清单不完整，已取消拉取');
  }
  const ids = data.graphs.map(graph => graph?.id);
  if (!ids.every(validFileId) || new Set(ids).size !== ids.length) throw new Error('规则清单包含无效或重复的 ID');
  return ids;
}

export function checkPreview(data, previous) {
  if (data?.graphId !== previous.id || (data.id !== undefined && data.id !== previous.id)
    || data.truncated || !validHash(data.hash)
    || ((previous.baseLayoutHash || data.layoutHash !== undefined) && !validHash(data.layoutHash))) {
    throw new Error('预览结果不完整或 ID 不一致');
  }
}

const existingRuleTools = new Set(['mijia_patch_graph', 'mijia_put_graph_text', 'mijia_update_graph', 'mijia_toggle_graph', 'mijia_delete_graph']);

// Unchanged positions in full nodes/upsert are not moves; the server checks those against the saved layout.
export function requireRevision(name, args) {
  if (!existingRuleTools.has(name)) return;
  if (!validHash(args?.baseHash)) throw new Error(`${name} 需要读取规则时的 baseHash`);
  const moving = args.layout?.mode === 'full' || Object.keys(args.positions ?? {}).length > 0
    || (Array.isArray(args.merge) && args.merge.some(entry => entry?.cfg && Object.hasOwn(entry.cfg, 'pos')));
  if ((moving || args.baseLayoutHash !== undefined) && !validHash(args.baseLayoutHash)) throw new Error(`${name} 需要读取规则时的 baseLayoutHash`);
}

const uncallableTools = new Map([
  ['mijia_auth', '一次性登录码不能写在命令行或 shell 历史里，请在 MCP 客户端里登录'],
  ['mijia_disconnect', '断开会影响所有共用这个 MCP 服务的客户端，请在 MCP 客户端里操作'],
]);

export function requireCallable(name) {
  const reason = uncallableTools.get(name);
  if (reason) throw new Error(`call 不支持 ${name}：${reason}`);
}

/** Pull refreshes headers but never replaces a local body that differs from the hub's. */
export function pulledRuleFile(data, previous, file) {
  const content = formatRuleFile(data, previous);
  if (previous?.text !== undefined && parseRuleFile(content, file).text !== previous.text) {
    throw new Error(`${file} 的规则正文与网关不同（可能有未推送的本地修改，或网关上的规则已被改动），未覆盖本地文件。要保留本地修改请先 push；要以网关为准请删除该文件后重新 pull`);
  }
  return content;
}

export function formatRuleFile(data, previous) {
  // get_graph returns id. put_graph_text returns graphId and older versions omit name/enable.
  const id = data.id ?? data.graphId;
  if (!validFileId(id) || (previous && id !== previous.id) || (data.id !== undefined && data.id !== id)
    || (data.graphId !== undefined && data.graphId !== id) || data.truncated || !validHash(data.hash) || !hasBody(data.text)
    || (data.name !== undefined && typeof data.name !== 'string') || (data.enable !== undefined && typeof data.enable !== 'boolean')
    || ((previous?.baseLayoutHash || data.layoutHash !== undefined) && !validHash(data.layoutHash))) {
    throw new Error('规则回执不完整或 ID 不一致，未覆盖本地文件，请先核对网关状态');
  }
  const name = (data.name ?? previous?.name ?? id).replace(/[\r\n]+/g, ' ');
  const enable = data.enable ?? previous?.enable;
  const enabledLine = enable === undefined ? '' : `# enable: ${enable}\n`;
  const layoutLine = data.layoutHash ? `# layout: ${data.layoutHash}\n` : '';
  const content = `# id: ${id}\n# name: ${name}\n${enabledLine}# base: ${data.hash}\n${layoutLine}\n${data.text.trimEnd()}\n`;
  const parsed = parseRuleFile(content, `${id}.rule`);
  if (parsed.baseLayoutHash !== data.layoutHash || (enable === undefined && parsed.enable !== undefined)) {
    throw new Error('规则正文不能补充回执缺少的文件头');
  }
  return content;
}
