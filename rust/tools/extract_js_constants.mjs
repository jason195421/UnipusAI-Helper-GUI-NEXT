#!/usr/bin/env node
/**
 * 从 Python 源码中提取"注入浏览器用的 JS 字符串常量"，输出 JSON（名 → 内容）。
 *
 * 用法：
 *   node rust/tools/extract_js_constants.mjs                 # 写入 rust/tools/js_constants.json
 *   node rust/tools/extract_js_constants.mjs --out 路径.json  # 指定输出文件
 *   node rust/tools/extract_js_constants.mjs --quiet         # 不打印清单
 *
 * 收集范围：
 *   - 形如 NAME_JS = r?"""...""" / r?'''...''' 的模块级常量或类体直接成员；
 *   - 兼容单行 NAME_JS = "..." / '...'；
 *   - 函数/方法内部的同名局部变量（例如测试夹具）会被跳过并记录在 skipped 里。
 *
 * 字符串求值规则与 Python 解释器保持一致：
 *   - 源码按 universal newline 读取：\r\n、\r 一律视为 \n；
 *   - r"""...""" 原始字符串不处理转义，但 \" 仍会阻止引号闭合（两个字符都保留）；
 *   - 普通字符串处理 \n \r \t \a \b \f \v \\ \' \" \0 \ooo \xhh \uXXXX \UXXXXXXXX
 *     以及行尾反斜杠续行；未知转义（如 \d）按 Python 3 规则原样保留反斜杠；
 *     \N{...} 需要完整 Unicode 名称表，这里不支持，遇到即报错（当前源码中并不存在）。
 */
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { fileURLToPath, pathToFileURL } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));

/** 与 Python 一致：把 \r\n 与孤立 \r 都规范成 \n。 */
export function normalizeNewlines(text) {
  return text.replace(/\r\n?/g, '\n');
}

/**
 * 解析从 src[from] 开始的一个 Python 字符串字面量（可带 r/b/f/u 前缀）。
 * 返回 { raw, value, end }，end 为闭合引号之后的下标。
 */
export function parsePyString(src, from) {
  let j = from;
  let raw = false;
  while (j < src.length && 'rRbBfFuU'.includes(src[j])) {
    if (src[j] === 'r' || src[j] === 'R') raw = true;
    j += 1;
  }
  const q = src[j];
  if (q !== '"' && q !== "'") throw new Error('parsePyString: 期望引号，位置 ' + from);
  const triple = src.startsWith(q + q + q, j);
  const openLen = triple ? 3 : 1;
  const quote = triple ? q + q + q : q;
  j += openLen;
  let out = '';
  const octal = '01234567';
  for (;;) {
    if (j >= src.length) throw new Error('parsePyString: 字符串未闭合，起始位置 ' + from);
    if (triple ? src.startsWith(q + q + q, j) : src[j] === q) {
      return { raw, quote, value: out, end: j + openLen };
    }
    const c = src[j];
    if (c !== '\\') {
      out += c;
      j += 1;
      continue;
    }
    if (raw) {
      // 原始字符串：反斜杠连同后一个字符原样保留，且使引号无法在此闭合。
      out += src.slice(j, j + 2);
      j += 2;
      continue;
    }
    const d = src[j + 1];
    switch (d) {
      case undefined:
        throw new Error('parsePyString: 反斜杠后字符串结束，位置 ' + j);
      case '\n':
        // 续行：吞掉换行以及下一行的前导空白。
        j += 2;
        while (j < src.length && (src[j] === ' ' || src[j] === '\t')) j += 1;
        break;
      case '\\': out += '\\'; j += 2; break;
      case "'": out += "'"; j += 2; break;
      case '"': out += '"'; j += 2; break;
      case 'n': out += '\n'; j += 2; break;
      case 'r': out += '\r'; j += 2; break;
      case 't': out += '\t'; j += 2; break;
      case 'a': out += '\x07'; j += 2; break;
      case 'b': out += '\x08'; j += 2; break;
      case 'f': out += '\x0c'; j += 2; break;
      case 'v': out += '\x0b'; j += 2; break;
      case 'x': {
        const hex = src.slice(j + 2, j + 4);
        if (!/^[0-9a-fA-F]{2}$/.test(hex)) throw new Error('parsePyString: 非法 \\x 转义，位置 ' + j);
        out += String.fromCharCode(parseInt(hex, 16));
        j += 4;
        break;
      }
      case 'u':
      case 'U': {
        const len = d === 'u' ? 4 : 8;
        const hex = src.slice(j + 2, j + 2 + len);
        if (!new RegExp('^[0-9a-fA-F]{' + len + '}$').test(hex)) throw new Error('parsePyString: 非法 \\' + d + ' 转义，位置 ' + j);
        out += String.fromCodePoint(parseInt(hex, 16));
        j += 2 + len;
        break;
      }
      case 'N':
        throw new Error('parsePyString: 不支持 \\N{...} 转义（位置 ' + j + '），请人工处理');
      default: {
        if (octal.includes(d)) {
          let k = j + 1;
          while (k < src.length && k < j + 4 && octal.includes(src[k])) k += 1;
          out += String.fromCharCode(parseInt(src.slice(j + 1, k), 8));
          j = k;
        } else {
          // 未知转义：Python 3 保留反斜杠与字符本身。
          out += '\\' + d;
          j += 2;
        }
      }
    }
  }
}

/** 行首空白长度（Tab 记 1 列，与项目源码风格一致）。 */
function indentOf(line) {
  return line.length - line.replace(/^[\s]+/, '').length;
}

/** 判断去掉字符串后的代码行是否是复合语句头（以冒号结尾且括号平衡）。 */
function classifyHead(code) {
  const t = code.trim();
  if (!t || !/:\s*$/.test(t)) return null;
  let depth = 0;
  for (const ch of t) {
    if ('([{'.includes(ch)) depth += 1;
    else if (')]}'.includes(ch)) depth -= 1;
  }
  if (depth !== 0) return null;
  const m = t.match(/^(?:async\s+)?(class|def)\s+([A-Za-z_]\w*)/);
  if (m) return { kind: m[1], name: m[2] };
  if (/^(?:async\s+)?def\b/.test(t)) return { kind: 'def', name: '' };
  return { kind: 'other', name: '' };
}

/**
 * 在单份 Python 源码中提取全部 NAME_JS 常量。
 * 返回 { constants: [...], skipped: [...] }。
 */
/** 从 src[open]（必须是左括号）开始跳过一个括号平衡的表达式，返回结束位置的下标。 */
function skipBalanced(src, open) {
  let depth = 0;
  let g = open;
  while (g < src.length) {
    const c = src[g];
    if (c === '"' || c === "'") {
      g = parsePyString(src, g).end;
      continue;
    }
    if (c === '#') {
      while (g < src.length && src[g] !== '\n') g += 1;
      continue;
    }
    if ('([{'.includes(c)) depth += 1;
    else if (')]}'.includes(c)) {
      depth -= 1;
      if (depth === 0) return g + 1;
    }
    g += 1;
  }
  throw new Error('skipBalanced: 括号未闭合，位置 ' + open);
}

/** 统计代码文本中未闭合的括号数量（字符串已被替换成空，不会干扰）。 */
function parenDepth(code) {
  let depth = 0;
  for (const ch of code) {
    if ('([{'.includes(ch)) depth += 1;
    else if (')]}'.includes(ch)) depth -= 1;
  }
  return depth;
}

export function extractFromSource(text, relPath) {
  const src = normalizeNewlines(text.replace(/^\uFEFF/, ''));
  const lineStart = [0];
  for (let i = 0; i < src.length; i += 1) if (src[i] === '\n') lineStart.push(i + 1);
  const lineEndOf = (li) => (li + 1 < lineStart.length ? lineStart[li + 1] - 1 : src.length);
  const lineOf = (idx) => {
    let lo = 0, hi = lineStart.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (lineStart[mid] <= idx) lo = mid; else hi = mid - 1;
    }
    return lo;
  };
  const constants = [];
  const skipped = [];
  // 块栈：记录 class / def / 其他复合语句头，用来区分"模块级 / 类属性 / 函数局部"。
  const stack = [];
  // 逻辑行累积：括号未闭合或行尾反斜杠时，下一物理行属于同一逻辑行。
  let acc = null;
  let li = 0;

  while (li < lineStart.length) {
    const off = lineStart[li];
    let lineEnd = lineEndOf(li);
    const indent = indentOf(src.slice(off, lineEnd));

    let code = '';
    let candidate = null;
    let g = off + indent;
    while (g < lineEnd) {
      const c = src[g];
      if (c === '#') break;
      if (c !== '"' && c !== "'") {
        code += c;
        g += 1;
        continue;
      }
      // 进入字符串：引号之前可能是 r/b/f/u 前缀，一并交给 parsePyString。
      const prefix = src.slice(off, g).match(/([rRbBfFuU]*)$/)[1];
      const strStart = g - prefix.length;
      const assign = src.slice(off, strStart).match(/^\s*([A-Za-z_]\w*_JS)\s*=\s*$/);
      const parsed = parsePyString(src, strStart);
      const endLine = lineOf(parsed.end - 1);
      let after = parsed.end;
      if (assign && !candidate) {
        // 所处块 = 块栈里缩进严格小于当前行的最近一层。
        const parent = [...stack].reverse().find((f) => f.indent < indent);
        const scope = indent === 0 ? 'module' : (parent && parent.kind === 'class' ? 'class' : 'local');
        const owner = scope === 'class' ? [...stack].reverse().find((f) => f.kind === 'class')?.name ?? '' : '';
        // 字面量之后允许两种形式：直接结束，或者 Python 的 % 格式化（"""...""" % (a, b)）。
        const tailStart = src.slice(after, lineEndOf(endLine));
        let format = null;
        const endsCleanly = (idx) => /^\s*(#.*)?$/.test(src.slice(idx, lineEndOf(lineOf(idx - 1))));
        if (endsCleanly(after)) {
          // 纯字面量常量
        } else if (/^\s*%/.test(tailStart)) {
          let k = after;
          while (src[k] !== '%') k += 1;
          let e = k + 1;
          while (e < src.length && /[ \t]/.test(src[e])) e += 1;
          if (src[e] === '(') {
            after = skipBalanced(src, e);
          } else {
            after = src.indexOf('\n', e);
            if (after < 0) after = src.length;
          }
          format = src.slice(k, after).replace(/\s+/g, ' ').trim();
          if (!endsCleanly(after)) format = null; // % 之后还有别的代码 → 视为复杂表达式
        }
        if (scope === 'local') {
          skipped.push({ file: relPath, line: li + 1, name: assign[1], reason: '函数或方法内部的局部变量，不是注入常量' });
        } else if (format === null && !endsCleanly(after)) {
          skipped.push({ file: relPath, line: li + 1, name: assign[1], reason: '字面量之后还有其他代码（拼接、方法调用等），未提取' });
        } else {
          const value = parsed.value;
          constants.push({
            name: assign[1],
            file: relPath,
            startLine: li + 1,
            endLine: lineOf(after - 1) + 1,
            literalEndLine: endLine + 1,
            scope,
            owner,
            raw: parsed.raw,
            quote: parsed.quote,
            format,
            chars: value.length,
            bytes: Buffer.byteLength(value, 'utf8'),
            sha256: crypto.createHash('sha256').update(value, 'utf8').digest('hex'),
            value,
          });
        }
        candidate = { endLine: lineOf(after - 1) };
      }
      code += '""';
      if (lineOf(after - 1) !== li) {
        li = lineOf(after - 1);
        lineEnd = lineEndOf(li);
      }
      g = after;
    }

    if (acc) acc.code += ' ' + code.trim();
    else acc = { indent, code, line: li + 1 };
    const backslashCont = /\\\s*$/.test(code);
    if (parenDepth(acc.code) > 0 || backslashCont) {
      li += 1;
      continue;
    }
    const logical = acc;
    acc = null;

    // 空行与纯注释行不参与代码结构分析（否则会把 class 从块栈里弹掉）。
    if (logical.code.trim() !== '') {
      while (stack.length && stack[stack.length - 1].indent >= logical.indent) stack.pop();
      if (!candidate) {
        const head = classifyHead(logical.code);
        if (head) stack.push({ indent: logical.indent, kind: head.kind, name: head.name });
        const jsAssign = logical.code.match(/^\s*([A-Za-z_]\w*_JS)\s*=/);
        if (jsAssign) skipped.push({ file: relPath, line: logical.line, name: jsAssign[1], reason: '右侧不是单一字符串字面量' });
      }
    }
    li += 1;
  }
  return { constants, skipped };
}

const SKIP_DIRS = new Set(['.git', 'node_modules', 'target', '__pycache__', '.pytest_cache', '.venv', 'venv', 'dist', 'build', 'rust']);

export function listPythonFiles(root) {
  const out = [];
  const walk = (dir) => {
    let ents;
    try { ents = fs.readdirSync(dir, { withFileTypes: true }); } catch { return; }
    for (const e of ents) {
      if (SKIP_DIRS.has(e.name)) continue;
      const p = path.join(dir, e.name);
      try {
        if (e.isDirectory()) walk(p);
        else if (e.isFile() && e.name.endsWith('.py')) out.push(p);
      } catch { /* 无权限目录直接跳过 */ }
    }
  };
  walk(root);
  return out;
}

export function extractAll(root) {
  const constants = [];
  const skipped = [];
  for (const file of listPythonFiles(root)) {
    const rel = path.relative(root, file).split(path.sep).join('/');
    const text = fs.readFileSync(file, 'utf8');
    const r = extractFromSource(text, rel);
    constants.push(...r.constants);
    skipped.push(...r.skipped);
  }
  const seen = new Map();
  for (const c of constants) {
    if (seen.has(c.name)) throw new Error('常量名重复：' + c.name + ' 出现在 ' + seen.get(c.name) + ' 与 ' + c.file + ':' + c.startLine);
    seen.set(c.name, c.file + ':' + c.startLine);
  }
  return { constants, skipped };
}

function formatTable(constants) {
  const rows = constants.map((c) => ({
    名称: c.name,
    位置: c.file + ':' + c.startLine + '-' + c.endLine,
    作用域: c.scope + (c.owner ? '(' + c.owner + ')' : ''),
    raw: c.raw ? '是' : '否',
    字节: c.bytes,
  }));
  return rows;
}

function isMain() {
  return process.argv[1] && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url;
}

if (isMain()) {
  const args = process.argv.slice(2);
  const getArg = (flag) => {
    const k = args.indexOf(flag);
    return k >= 0 ? args[k + 1] : undefined;
  };
  const quiet = args.includes('--quiet');
  const root = path.resolve(getArg('--root') || path.join(SCRIPT_DIR, '..', '..'));
  const out = path.resolve(getArg('--out') || path.join(SCRIPT_DIR, 'js_constants.json'));
  const { constants, skipped } = extractAll(root);
  const payload = {
    generatedAt: new Date().toISOString(),
    root,
    count: constants.length,
    constants,
    skipped,
  };
  fs.mkdirSync(path.dirname(out), { recursive: true });
  fs.writeFileSync(out, JSON.stringify(payload, null, 2) + '\n', 'utf8');
  if (!quiet) {
    console.log('提取完成：' + constants.length + ' 个 JS 常量，跳过 ' + skipped.length + ' 处 → ' + out);
    console.table(formatTable(constants));
    for (const s of skipped) console.log('  跳过 ' + s.file + ':' + s.line + ' ' + s.name + ' —— ' + s.reason);
  }
}
