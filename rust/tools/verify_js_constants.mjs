#!/usr/bin/env node
/**
 * 校验 rust/crates/unipus-browser/src/scripts/mod.rs 中的 JS 常量与 tools/js_constants.json 逐字节一致。
 *
 * 用法：node rust/tools/verify_js_constants.mjs
 * 退出码 0 表示全部一致；任何缺失 / 多余 / 内容不同都会列出并以 1 退出。
 */
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const jsonPath = path.join(SCRIPT_DIR, 'js_constants.json');
const rustPath = path.join(SCRIPT_DIR, '..', 'crates', 'unipus-browser', 'src', 'scripts', 'mod.rs');

const expected = JSON.parse(fs.readFileSync(jsonPath, 'utf8')).constants;
const rust = fs.readFileSync(rustPath, 'utf8');

/** 解析 r###"..."### 形式的原始字符串。 */
function parseRawStrings(source) {
  const found = new Map();
  const re = /pub const ([A-Z_][A-Z0-9_]*): &str\s*=\s*r(#+)"([\s\S]*?)"\2;/g;
  let m;
  while ((m = re.exec(source)) !== null) found.set(m[1], m[3]);
  return found;
}

const actual = parseRawStrings(rust);
const problems = [];
for (const entry of expected) {
  const got = actual.get(entry.name);
  if (got === undefined) problems.push(`缺少常量 ${entry.name}`);
  else if (got !== entry.value) problems.push(`内容不一致: ${entry.name}`);
}
for (const name of actual.keys()) {
  if (!expected.some((e) => e.name === name)) problems.push(`多余常量 ${name}`);
}
if (problems.length) {
  console.error(problems.join('\n'));
  process.exit(1);
}
console.log(`OK: ${expected.length} 个 JS 常量与 Python 源逐字节一致`);
