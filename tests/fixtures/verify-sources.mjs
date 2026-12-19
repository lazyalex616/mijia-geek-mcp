// 只读核对兼容性基线。实现改动后先审查差异，再手工更新 README 中的快照。
import { createHash } from 'node:crypto';
import { readdirSync, readFileSync } from 'node:fs';

const root = new URL('../../', import.meta.url);
function files(dir, recursive = false) {
  return readdirSync(new URL(dir, root), { withFileTypes: true }).flatMap(entry => {
    const name = dir + entry.name;
    if (entry.isFile()) return [name];
    return recursive && entry.isDirectory() ? files(name + '/', true) : [];
  }).sort();
}

const source = files('src/', true).filter(name => name.endsWith('.ts'));
const groups = [
  ['src/**/*.ts', source],
  ['src/mcp/tools/*.ts', source.filter(name => /^src\/mcp\/tools\/[^/]+\.ts$/.test(name))],
  ['src/core/tools/*.ts', source.filter(name => /^src\/core\/tools\/[^/]+\.ts$/.test(name))],
  ['scripts/rule*.mjs', files('scripts/').filter(name => /^scripts\/rule.*\.mjs$/.test(name))],
];
const rows = readFileSync(new URL('./README.md', import.meta.url), 'utf8').split(/\r?\n/);
for (const [pattern, paths] of groups) {
  const digest = createHash('sha256');
  for (const path of paths) {
    const content = readFileSync(new URL(path, root), 'utf8').replace(/^\uFEFF/, '').replaceAll('\r\n', '\n');
    digest.update(path).update('\0').update(createHash('sha256').update(content).digest());
  }
  const prefix = '| `' + pattern + '` | ';
  const row = prefix + paths.length + ' | `' + digest.digest('hex') + '` |';
  const recorded = rows.filter(line => line.startsWith(prefix));
  if (!paths.length || recorded.length !== 1 || recorded[0] !== row) {
    console.error('Review changes before updating tests/fixtures/README.md\n' + row);
    process.exitCode = 1;
  }
}
if (!process.exitCode) console.log('Verified all four TypeScript reference groups.');
