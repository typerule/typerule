// The editors' copies of the queries up to date (scripts/sync-editors.mjs); every TypeRule
// file of the repository read by the grammar: no syntax error anywhere, and every statement of the .tr/.trp files starting where the compiler's layout starts it, at
// the same depth of blocks (crates/typerule-syntax, example statement_starts).
//
// node scripts/check-sources.mjs        (from editors/tree-sitter-typerule)

import { execFileSync } from 'node:child_process';
import { readdirSync, readFileSync } from 'node:fs';
import { outputs } from './sync-editors.mjs';
import { join, relative, resolve } from 'node:path';

const here = resolve(import.meta.dirname, '..');
const root = resolve(here, '../..');
const skip = new Set(['node_modules', '.git', 'target', '.target', 'dist']);

function sources(dir, out = []) {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    if (skip.has(e.name)) continue;
    const p = join(dir, e.name);
    if (e.isDirectory()) sources(p, out);
    else if (/\.(tr|trp|tri)$/.test(e.name)) out.push(p);
  }
  return out;
}

const files = sources(root).sort();
const big = { maxBuffer: 1 << 28, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] };
const ts = (args) => execFileSync('npx', ['tree-sitter', 'parse', ...args], { cwd: here, ...big });

// 0. the editors' copies up to date
const stale = Object.entries(outputs()).filter(([path, text]) => {
  try {
    return readFileSync(path, 'utf8') !== text;
  } catch {
    return true;
  }
});
if (stale.length) {
  for (const [path] of stale) console.error(`not up to date: ${relative(root, path)}`);
  console.error('run: node scripts/sync-editors.mjs');
  process.exit(1);
}

// 1. no errors
let failed = [];
try {
  ts(['-q', ...files]);
} catch (e) {
  failed = String(e.stdout).split('\n').filter((l) => /ERROR|MISSING/.test(l));
}
if (failed.length) {
  console.error(`${failed.length} files not read by the grammar:\n${failed.join('\n')}`);
  process.exit(1);
}

// 2. the same statements as the compiler
const programs = files.filter((f) => !f.endsWith('.tri'));
const expected = execFileSync(
  'cargo',
  ['run', '-q', '-p', 'typerule-syntax', '--example', 'statement_starts', '--', ...programs],
  { cwd: root, ...big },
).trim().split('\n');

const actual = [];
const trees = ts(programs).split(/^(?=\(source_file)/m).filter((t) => t.trim());
if (trees.length !== programs.length) {
  console.error(`${programs.length} files, ${trees.length} trees`);
  process.exit(1);
}
trees.forEach((tree, i) => {
  const stack = [];
  for (const line of tree.split('\n')) {
    const m = line.match(/^(\s*)(?:\w+: )?\((\w+) \[(\d+), (\d+)\]/);
    if (!m) continue;
    const [, indent, kind, row, col] = m;
    while (stack.length && stack.at(-1).indent >= indent.length) stack.pop();
    if (kind === 'statement') {
      const depth = stack.filter((s) => s.kind === 'block').length;
      actual.push(`${programs[i]}\t${row}\t${col}\t${depth}`);
    }
    stack.push({ indent: indent.length, kind });
  }
});

const want = new Set(expected);
const got = new Set(actual);
const missing = expected.filter((s) => !got.has(s));
const extra = actual.filter((s) => !want.has(s));
for (const s of missing.slice(0, 10)) console.error(`compiler only: ${relative(root, s)}`);
for (const s of extra.slice(0, 10)) console.error(`grammar only:  ${relative(root, s)}`);
if (missing.length || extra.length) process.exit(1);
console.log(`${files.length} files read; ${expected.length} statements where the compiler has them`);
