//! 注入浏览器执行的 JavaScript 常量（从 Python 源码逐字节迁移）。
//!
//! 由 tools/extract_js_constants.mjs 从 UnipusAI_Helper.py / unipus_helper 中提取、
//! tools/verify_js_constants.mjs 校验与 Python 字符串逐字节一致。
//! 内容一字不改，保证页面侧行为与原版相同；常量名与 Python 保持一致以便对照源码。

/// 来源：UnipusAI_Helper.py:?
pub const DROPDOWN_TRIGGER_JS: &str = r#"
const root = arguments[0];
const SEL = %s;
const LABEL = %s;
const visible = (el) => el && el.getClientRects && el.getClientRects().length > 0;
const byText = [];
const seen = new Set();
const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
let node;
while ((node = walker.nextNode())) {
    if ((node.textContent || '').indexOf(LABEL) < 0) continue;
    let el = node.parentElement;
    let picked = null;
    for (let i = 0; i < 4 && el && el !== root; i++) {
        if (el.matches('a,button,[role="button"],[role="combobox"],[class*="select"],[class*="dropdown"],[tabindex]')) {
            picked = el;
            break;
        }
        el = el.parentElement;
    }
    const target = picked || node.parentElement;
    if (visible(target) && !seen.has(target)) { seen.add(target); byText.push(target); }
}
if (byText.length) return byText;
const bySelector = [];
root.querySelectorAll(SEL).forEach(function (el) {
    if (visible(el) && !seen.has(el)) { seen.add(el); bySelector.push(el); }
});
return bySelector;
"#;

/// 来源：UnipusAI_Helper.py:?
pub const VOCAB_CARD_JS: &str = r#"
return (function (root) {
  const scope = root || document;
  const wrapper = (scope.matches && scope.matches('.vocabulary-wrapper'))
      ? scope
      : (scope.querySelector('.vocabulary-wrapper') ||
         document.querySelector('.vocabulary-wrapper'));
  if (!wrapper) { return {}; }
  const slide = wrapper.querySelector('.swiper-slide-active') ||
                wrapper.querySelector('.swiper-vocabulary-slide');
  if (!slide) { return {}; }
  const txt = function (sel) {
    const n = slide.querySelector(sel);
    return n ? (n.innerText || n.textContent || '').trim() : '';
  };
  const audioNode = slide.querySelector('.soundWrap .question-audio audio, .soundWrap audio');
  const raw = audioNode
      ? (audioNode.getAttribute('src') || audioNode.getAttribute('title') || '')
      : '';
  let duration = 0;
  const dm = raw.match(/duration=([0-9.]+)/);
  if (dm) { duration = parseFloat(dm[1]); }
  let name = '';
  const nm = raw.match(/name=([^&]*)/);
  if (nm) { try { name = decodeURIComponent(nm[1]); } catch (e) { name = nm[1]; } }
  let index = 0, total = 0;
  const spans = wrapper.querySelectorAll('.progressBar .ratio span');
  if (spans.length >= 2) {
    index = parseInt((spans[0].innerText || spans[0].textContent || '').trim(), 10) || 0;
    total = parseInt((spans[1].innerText || spans[1].textContent || '')
        .replace(/[^0-9]/g, ''), 10) || 0;
  }
  const button = slide.querySelector('.ucomp-recorder .button-record, .button-record');
  const recordings = Array.from(slide.querySelectorAll('.practice-recorder audio'))
      .map(a => a.getAttribute('src') || '').filter(Boolean);
  return {
    word: txt('.vocWord .component-htmlview'),
    definition: txt('.explanations'),
    audio: raw,
    duration: duration,
    name: name,
    index: index,
    total: total,
    slideCount: wrapper.querySelectorAll('.swiper-slide:not(.swiper-slide-duplicate)').length,
    hasButton: !!button,
    recording: !!(button && button.querySelector('svg rect[fill="currentColor"]')),
    recordings: recordings
  };
})(arguments[0]);
"#;

/// 来源：UnipusAI_Helper.py:?
pub const VOCAB_NEXT_JS: &str = r#"
return (function (root, reset) {
  const scope = root || document;
  const wrapper = (scope.matches && scope.matches('.vocabulary-wrapper'))
      ? scope
      : (scope.querySelector('.vocabulary-wrapper') ||
         document.querySelector('.vocabulary-wrapper'));
  if (!wrapper) { return ''; }
  const sw = wrapper.querySelector('.swiper-container') ||
             wrapper.querySelector('[class*="swiper-container"]');
  const move = function (inst) {
    const method = reset ? 'slideTo' : 'slideNext';
    if (!inst || typeof inst[method] !== 'function') { return false; }
    if (reset) { inst.slideTo(0, 0); } else { inst.slideNext(0); }
    return true;
  };
  if (sw && move(sw.swiper)) {
    return 'swiper';
  }
  const btn = !reset && wrapper.querySelector(
      '.swiper-button-next, .action.next, [class*="vocNext"], [class*="next-btn"], [class*="nextBtn"]');
  if (btn) { btn.click(); return 'button'; }
  for (const key of ['vocSwiper', 'swiper', 'mySwiper']) {
    const inst = window[key];
    if (move(inst)) {
      return 'window.' + key;
    }
  }
  return '';
})(arguments[0], arguments[1]);
"#;

/// 来源：UnipusAI_Helper.py:?
pub const VOCAB_PAIRS_JS: &str = r#"
return (function () {
  const out = [];
  const seen = new Set();
  const CJK = /[\u4e00-\u9fa5]/;
  const push = function (en, zh) {
    en = (en || '').replace(/\s+/g, ' ').trim().replace(/^[\s"'“”]+|[\s"'“”]+$/g, '');
    zh = (zh || '').replace(/\s+/g, ' ').trim();
    if (!en || !zh) { return; }
    if (!/[A-Za-z]{2}/.test(en) || CJK.test(en)) { return; }
    if (!CJK.test(zh)) { return; }
    if (en.length > 80 || zh.length > 40) { return; }
    const key = en.toLowerCase() + '|' + zh;
    if (seen.has(key)) { return; }
    seen.add(key);
    out.push({ en: en, zh: zh });
  };
  const decodeName = function (raw) {
    const match = raw.match(/name=([^&]*)/);
    if (!match) { return ''; }
    try { return decodeURIComponent(match[1]); } catch (e) { return match[1]; }
  };
  const rowText = function (row) {
    const lines = (row.innerText || '').split('\n').map(function (s) { return s.trim(); })
      .filter(function (s) { return s.length > 0; });
    let en = '', zh = '';
    for (const line of lines) {
      if (!zh && CJK.test(line)) { zh = line; continue; }
      if (!en && /[A-Za-z]{2}/.test(line) && !CJK.test(line) && line.length <= 80) { en = line; }
    }
    return { en: en, zh: zh };
  };
  const wrapRows = Array.from(document.querySelectorAll('.record-button-wrap'));
  for (const wrap of wrapRows) {
    const row = wrap.closest('.oral-study-sentence') || wrap.closest('.record-button-group') ||
      wrap.parentElement;
    if (!row) { continue; }
    const text = rowText(row);
    const audio = wrap.querySelector('audio');
    const fromAudio = audio ? decodeName(audio.getAttribute('src') || '') : '';
    push(fromAudio || text.en, text.zh);
  }

  const listRows = Array.from(document.querySelectorAll(
    '.vocabulary-list li, .word-list li, .vocab-list li, .vocabulary-item, .word-item'));
  for (const row of listRows) {
    const text = rowText(row);
    push(text.en, text.zh);
  }
  return out;
})();
"#;

/// 来源：UnipusAI_Helper.py:?
pub const RECORD_MIC_BOOTSTRAP_JS: &str = r#"
(function () {
  if (window.__ucRec) { return; }
  const md = navigator.mediaDevices || (navigator.mediaDevices = {});
  const api = { buf: null, ctx: null, pad: 0.8, calls: 0, dur: 0, srcDur: 0, maxDur: 0 };
  api.ctxOf = function () {
    const AudioContextType = window.AudioContext || window.webkitAudioContext;
    if (typeof AudioContextType !== 'function') {
      throw new Error('Web Audio API is unavailable');
    }
    return api.ctx || (api.ctx = new AudioContextType());
  };
  api.ready = async function () {
    const ctx = api.ctxOf();
    if (ctx.state === 'closed') { throw new Error('AudioContext is closed'); }
    if (ctx.state !== 'running') {
      await new Promise((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error('AudioContext did not resume within 5000 ms')), 5000);
        Promise.resolve().then(() => ctx.resume()).then(
          () => { clearTimeout(timer); resolve(); },
          error => { clearTimeout(timer); reject(error); }
        );
      });
    }
    if (ctx.state !== 'running') {
      throw new Error('AudioContext is not running: ' + ctx.state);
    }
    return ctx;
  };
  api.silent = async function () {
    const ctx = await api.ready();
    return ctx.createMediaStreamDestination().stream;
  };
  api.stream = async function () {
    const ctx = await api.ready();
    if (!api.buf) { return ctx.createMediaStreamDestination().stream; }
    const padSec = api.pad || 0;
    const sr = api.buf.sampleRate;

    let srcFrames = api.buf.length;
    if (api.maxDur > 0 && srcFrames > Math.round(api.maxDur * sr)) {
      srcFrames = Math.round(api.maxDur * sr);
    }
    const frames = srcFrames + Math.round(padSec * sr);
    const buf = ctx.createBuffer(api.buf.numberOfChannels, frames, sr);
    const fade = Math.min(Math.round(0.25 * sr), Math.floor(srcFrames / 4));
    for (let c = 0; c < api.buf.numberOfChannels; c++) {
      const src = api.buf.getChannelData(c);
      const dst = buf.getChannelData(c);
      dst.set(src.subarray(0, srcFrames), Math.round(padSec * sr));
      for (let i = 0; i < fade; i++) {
        dst[frames - 1 - i] *= i / fade;
      }
    }
    const src = ctx.createBufferSource();
    src.buffer = buf;
    const dest = ctx.createMediaStreamDestination();
    src.connect(dest);
    src.start();
    api.calls += 1;
    api.dur = buf.duration;
    return dest.stream;
  };
  md.getUserMedia = function () { return api.stream(); };
  md.getDisplayMedia = md.getDisplayMedia || function () { return api.silent(); };
  window.__ucRec = api;
})();
"#;

/// 来源：UnipusAI_Helper.py:?
pub const BACKGROUND_GUARD_JS: &str = r#"
(function () {
  if (typeof window === 'undefined' || window.__ucBgGuard) { return; }
  const guard = { installed: true, rafFallbackActive: false };
  window.__ucBgGuard = guard;

  const docProto = (typeof Document !== 'undefined' && Document.prototype) || null;
  const docTarget = docProto || (typeof document !== 'undefined' ? document : null);
  const defineGetter = function (target, prop, value) {
    if (!target) { return; }
    try {
      Object.defineProperty(target, prop, { configurable: true, get: function () { return value; } });
    } catch (_) {}
  };
  defineGetter(docTarget, 'hidden', false);
  defineGetter(docTarget, 'webkitHidden', false);
  defineGetter(docTarget, 'visibilityState', 'visible');
  defineGetter(docTarget, 'webkitVisibilityState', 'visible');
  if (docTarget) {
    try {
      Object.defineProperty(docTarget, 'hasFocus', {
        configurable: true,
        writable: true,
        value: function hasFocus() { return true; }
      });
    } catch (_) {}
  }

  const stopVisibility = function (e) {
    if (e && typeof e.stopImmediatePropagation === 'function') {
      e.stopImmediatePropagation();
    }
  };
  const stopWindowBlur = function (e) {
    if (e && e.target === window && typeof e.stopImmediatePropagation === 'function') {
      e.stopImmediatePropagation();
    }
  };
  if (typeof window.addEventListener === 'function') {
    window.addEventListener('visibilitychange', stopVisibility, true);
    window.addEventListener('webkitvisibilitychange', stopVisibility, true);
    window.addEventListener('blur', stopWindowBlur, true);
  }
  if (typeof document !== 'undefined' && typeof document.addEventListener === 'function') {
    document.addEventListener('visibilitychange', stopVisibility, true);
    document.addEventListener('webkitvisibilitychange', stopVisibility, true);
  }

  const origSetTimeout = typeof window.setTimeout === 'function' ? window.setTimeout.bind(window) : setTimeout;
  const origClearTimeout = typeof window.clearTimeout === 'function' ? window.clearTimeout.bind(window) : clearTimeout;
  const origRaf = typeof window.requestAnimationFrame === 'function' ? window.requestAnimationFrame.bind(window) : null;
  const origCancelRaf = typeof window.cancelAnimationFrame === 'function' ? window.cancelAnimationFrame.bind(window) : null;
  const now = function () {
    return (typeof performance !== 'undefined' && typeof performance.now === 'function')
      ? performance.now()
      : Date.now();
  };

  if (origRaf || typeof origSetTimeout === 'function') {
    const pending = new Map();
    let nextId = 1;
    let probePending = false;
    let lastProbe = 0;
    let probeRafId = null;
    let probeTimerId = null;

    const runEntry = function (id, cb, ts) {
      const entry = pending.get(id);
      if (!entry) { return; }
      pending.delete(id);
      if (entry.rafId !== null && origCancelRaf) {
        try { origCancelRaf(entry.rafId); } catch (_) {}
      }
      if (entry.timerId !== null) {
        try { origClearTimeout(entry.timerId); } catch (_) {}
      }
      if (typeof cb === 'function') {
        cb(typeof ts === 'number' ? ts : now());
      }
    };

    const maybeProbeNative = function () {
      if (!origRaf || probePending) { return; }
      const t = Date.now();
      if (t - lastProbe < 2000) { return; }
      lastProbe = t;
      probePending = true;
      let settled = false;
      probeTimerId = origSetTimeout(function () {
        if (settled) { return; }
        settled = true;
        probePending = false;
        probeTimerId = null;
        if (probeRafId !== null && origCancelRaf) {
          try { origCancelRaf(probeRafId); } catch (_) {}
        }
        probeRafId = null;
      }, 50);
      probeRafId = origRaf(function () {
        if (settled) { return; }
        settled = true;
        if (probeTimerId !== null) {
          try { origClearTimeout(probeTimerId); } catch (_) {}
          probeTimerId = null;
        }
        probePending = false;
        probeRafId = null;
        guard.rafFallbackActive = false;
      });
    };

    window.requestAnimationFrame = function requestAnimationFrame(cb) {
      const id = nextId++;
      const entry = { rafId: null, timerId: null };
      pending.set(id, entry);
      if (guard.rafFallbackActive || !origRaf) {
        if (origRaf) { maybeProbeNative(); }
        entry.timerId = origSetTimeout(function () { runEntry(id, cb, now()); }, 16);
        return id;
      }
      entry.timerId = origSetTimeout(function () {
        guard.rafFallbackActive = true;
        lastProbe = Date.now();
        runEntry(id, cb, now());
      }, 80);
      entry.rafId = origRaf(function (ts) {
        runEntry(id, cb, ts);
      });
      return id;
    };

    window.cancelAnimationFrame = function cancelAnimationFrame(id) {
      const entry = pending.get(id);
      if (!entry) { return; }
      pending.delete(id);
      if (entry.rafId !== null && origCancelRaf) {
        try { origCancelRaf(entry.rafId); } catch (_) {}
      }
      if (entry.timerId !== null) {
        try { origClearTimeout(entry.timerId); } catch (_) {}
      }
    };
  }

  const wrapAudioContext = function (name) {
    const Orig = window[name];
    if (typeof Orig !== 'function' || Orig.__ucBgWrapped) { return; }
    const Wrapped = function () {
      const ctx = new Orig(...arguments);
      try {
        if (ctx && typeof ctx.addEventListener === 'function' && typeof ctx.resume === 'function') {
          let lastResume = 0;
          ctx.addEventListener('statechange', function () {
            if (ctx.state === 'suspended') {
              const t = Date.now();
              if (t - lastResume >= 200) {
                lastResume = t;
                try {
                  const res = ctx.resume();
                  if (res && typeof res.catch === 'function') { res.catch(function () {}); }
                } catch (_) {}
              }
            }
          });
        }
      } catch (_) {}
      return ctx;
    };
    Wrapped.prototype = Orig.prototype;
    try { Object.setPrototypeOf(Wrapped, Orig); } catch (_) {}
    Wrapped.__ucBgWrapped = true;
    window[name] = Wrapped;
  };
  wrapAudioContext('AudioContext');
  wrapAudioContext('webkitAudioContext');
})();
"#;

/// 来源：UnipusAI_Helper.py:?
pub const RECORD_MIC_JS: &str = r#"
const done = arguments[arguments.length - 1];
const b64 = arguments[0] || '';
const pad = (typeof arguments[1] === 'number') ? arguments[1] : 0.8;
const maxDur = (typeof arguments[2] === 'number') ? arguments[2] : 0;
const range = arguments[3] !== done ? arguments[3] : null;
(async () => {
  const api = window.__ucRec;
  if (!api) { done({ ok: false, err: 'bootstrap missing' }); return; }
  if (!Number.isFinite(pad) || pad < 0 || !Number.isFinite(maxDur) || maxDur < 0) {
    throw new Error('Audio padding and duration must be finite non-negative numbers');
  }
  api.pad = pad;
  api.maxDur = maxDur;
  const ctx = await api.ready();
  if (!b64) { done({ ok: true, dur: api.dur, srcDur: api.srcDur, pad: pad, reused: true, state: ctx.state }); return; }
  api.buf = null;
  api.srcDur = 0;
  api.dur = 0;
  const raw = atob(b64);
  const u8 = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i++) u8[i] = raw.charCodeAt(i);
  let buf = await ctx.decodeAudioData(u8.buffer);
  if (range) {
    const start = Math.round(range.start * buf.sampleRate);
    const end = Math.min(buf.length, Math.round(range.end * buf.sampleRate));
    if (end <= start || range.end > buf.duration + 0.05) {
      done({ ok: false, err: 'invalid video cue' }); return;
    }
    const clip = ctx.createBuffer(buf.numberOfChannels, end - start, buf.sampleRate);
    for (let channel = 0; channel < buf.numberOfChannels; channel++) {
      clip.copyToChannel(buf.getChannelData(channel).subarray(start, end), channel);
    }
    buf = clip;
  }
  await api.ready();
  api.buf = buf;
  api.srcDur = buf.duration;
  const usable = maxDur > 0 ? Math.min(buf.duration, maxDur) : buf.duration;
  api.dur = usable + pad;
  done({ ok: true, dur: api.dur, srcDur: api.srcDur, sr: buf.sampleRate, pad: pad, maxDur: maxDur, state: ctx.state });
})().catch((e) => done({ ok: false, err: String(e) }));
"#;

/// 来源：UnipusAI_Helper.py:?
pub const RECORD_ITEMS_JS: &str = r#"
const root = arguments[0] || document;
const tidy = function (value) {
  let text = (value || '');
  for (const mark of ['(w)', '(W)', '(s)', '(S)']) {
    text = text.split(mark).join(' ');
  }
  return text.split(' ').filter(function (part) { return part.length > 0; })
    .join(' ').trim();
};
const oneLine = function (value) {
  const parts = (value || '').split(String.fromCharCode(10));
  const out = [];
  for (const part of parts) {
    const clean = tidy(part);
    if (clean) { out.push(clean); }
  }
  return out.join(' ');
};
const audioOf = function (scope) {
  if (!scope) { return null; }
  let nodes = [];
  try { nodes = Array.from(scope.querySelectorAll('audio')); } catch (e) { nodes = []; }
  const usable = nodes.filter(function (audio) {
    if (audio.closest('.audio-replay')) { return false; }
    const src = audio.getAttribute('src') || audio.getAttribute('data-src') ||
      audio.getAttribute('title') || '';
    return src.indexOf('http') === 0 || src.indexOf('data:') === 0;
  });
  const origin = usable.find(function (audio) {
    return !!audio.closest('.question-audio');
  });
  return origin || usable[0] || null;
};
return Array.from(arguments[1]).map(function (button) {
  const wrap = button.closest('.record-button-wrap');
  const paragraph = button.closest('.oral-paragraph-container');
  const group = button.closest('.record-button-group');


  const oralBox = button.closest('.oral-personal-state-wrapper');
  const row = button.closest('.oral-study-sentence') || paragraph || root;
  let audio = null;
  for (const scope of [paragraph, group, row]) {
    audio = audioOf(scope);
    if (audio) { break; }
  }
  if (!audio) { audio = audioOf(wrap); }
  const song = (group && group.querySelector('.question-audio.audio-origin')) ||
    (row && row.querySelector('.question-audio.audio-origin'));
  const raw = audio
    ? (audio.getAttribute('src') || audio.getAttribute('data-src') ||
       audio.getAttribute('title') || '')
    : (song ? (song.getAttribute('title') || '') : '');
  let passage = null;
  for (const scope of [paragraph, row]) {
    if (!scope) { continue; }
    passage = scope.querySelector('.sentence-html-container') ||
      scope.querySelector('.oral-personal-state-sentence-container');
    if (passage) { break; }
  }
  const text = passage ? oneLine(passage.innerText || passage.textContent || '') : '';

  const promptBox = oralBox ? oralBox.querySelector('.oral-personal-state-oral-container') : null;
  const promptText = promptBox
    ? oneLine(promptBox.innerText || promptBox.textContent || '') : '';
  let lines = [];
  if (row) {
    lines = (row.innerText || '').split(String.fromCharCode(10))
      .map(function (part) { return tidy(part); })

      .filter(function (part) {
        return part.length > 0 && !/^\d{1,2}:\d{2}$/.test(part) &&
          part.indexOf('点击按钮') === -1 && part.indexOf('结束录音') === -1;
      });
  }
  const rows = Array.from(document.querySelectorAll('.oral-study-sentence'));
  return {
    raw: raw,
    name: text || promptText || (lines.length ? lines[0] : ''),
    text: text,

    prompt: promptText,
    lines: lines.slice(0, 4),
    src: song ? (song.getAttribute('title') || '') : '',
    rowIndex: rows.indexOf(row)
  };
});
"#;

/// 来源：UnipusAI_Helper.py:?
pub const RECORD_ROW_STATE_JS: &str = r#"
return (function (root, idx, selectors) {
  const blank = { text: '', score: null, stop: false, wave: '', recorded: false,
                  htmlLen: 0, blob: 0, uploaded: 0 };
  if (!root) { return blank; }
  const sel = (selectors && selectors.length) ? selectors.join(',') : '.record-icon.button-record';
  let rows;
  try {
    rows = (root.matches && root.matches('.oral-study-sentence'))
      ? [root]
      : Array.from(root.querySelectorAll('.oral-study-sentence'));
  } catch (e) { rows = []; }
  if (!rows.length) {
    try {
      rows = (root.matches && root.matches('.question-common-abs-reply > .item'))
        ? [root]
        : Array.from(root.querySelectorAll('.question-video-dub-pc .question-common-abs-reply > .item'));
    } catch (e) { rows = []; }
  }
  if (!rows.length) {
    try { rows = Array.from(root.querySelectorAll('.record-button-group')); } catch (e) { rows = []; }
  }
  if (!rows.length) { rows = [root]; }
  const row = rows[idx] || rows[0];
  if (!row) { return blank; }



  let scope = row;
  const outer = row.closest('.oral-paragraph-container, .p-oral-personal-state');
  if (outer && !row.querySelector('.score_layout') &&
      outer.querySelectorAll(sel).length === 1) {
    scope = outer;
  }
  const node = row.querySelector('.score_layout') ||
    (row.matches && row.matches('.item') ? row.querySelector('.score') : null) ||
    scope.querySelector('.score_layout');
  const text = node ? ((node.innerText || node.textContent || '').trim()) : '';
  const match = text.match(/(\d{1,3}(?:\.\d+)?)/);
  const icon = row.querySelector(sel);
  let reactRecording = null;
  if (icon) {
    try {
      const fiberKey = Object.keys(icon).find(key => key.startsWith('__reactFiber'));
      let fiber = fiberKey ? icon[fiberKey] : null;
      let depth = 0;
      while (fiber && depth++ < 6) {
        const props = fiber.memoizedProps;
        if (props && typeof props.isRecording === 'boolean') {
          reactRecording = props.isRecording;
          break;
        }
        fiber = fiber.return;
      }
    } catch (e) {}
  }
  const stop = reactRecording !== null ? reactRecording : !!(
    icon && (icon.querySelector('svg rect[fill="currentColor"]') ||
      Array.from(icon.querySelectorAll('svg circle[stroke-dasharray]')).some(circle => {
        const offset = circle.getAttribute('stroke-dashoffset');
        return !(offset !== null && Number.parseFloat(offset) === 0 &&
          circle.closest('svg') && circle.closest('svg').querySelector('path'));
      }))
  );
  const waveNode = scope.querySelector('.audio-control-box.audio-control-wave');


  const audios = Array.from(scope.querySelectorAll('audio')).filter(function (a) {
    if (a.closest('.paragraphPlayerContainer')) { return false; }
    if (a.closest('.record-button-wrap') && !a.closest('.audio-replay')) { return false; }
    return ((a.getAttribute('src') || '').length > 0);
  });
  const blob = audios.filter(function (a) {
    const src = a.getAttribute('src') || '';
    return src.indexOf('blob:') === 0 || src.indexOf('data:') === 0;
  }).length;
  const uploaded = audios.length - blob;
  return {
    text: text,
    score: match ? parseFloat(match[1]) : null,
    stop: stop,
    wave: waveNode ? waveNode.className : '',
    recorded: (blob + uploaded) > 0,
    htmlLen: (scope.innerHTML || '').length,
    blob: blob,
    uploaded: uploaded,
    replay: (scope.querySelector('.audio-replay audio') &&
      (scope.querySelector('.audio-replay audio').getAttribute('src') || '')) || ''
  };
})(arguments[0], arguments[1], arguments[2]);
"#;

/// 来源：UnipusAI_Helper.py:?
pub const ORAL_ALOUD_STATE_JS: &str = r#"
const score = document.querySelector('.score_layout');
const btn = document.querySelector('.p-oral-aloud-button');
const timer = document.querySelector('.count-down-time');
const text = score ? (score.innerText || '').replace(/[^0-9.]/g, '') : '';
return {
    score: text,
    btn: btn ? (btn.innerText || '').replace(/\s+/g, ' ').trim() : '',
    timer: timer ? (timer.innerText || '').trim() : '',
    recording: !!document.querySelector('[class*="record-sentence-container"]'),
    done: !!document.querySelector('.p-oral-aloud [class*="luyin"], .p-oral-aloud [class*="huifang"]')
};
"#;

/// 来源：UnipusAI_Helper.py:?
pub const RECORD_STATE_JS: &str = r#"
return (function () {

  const rows = Array.from(document.querySelectorAll('.oral-study-sentence, .record-button-group'));
  const pick = (row) => {
    const score = row.querySelector('.score_layout');
    const wave = row.querySelector('.audio-control-box.audio-control-wave');
    return {
      score: score ? (score.innerText || score.textContent || '').trim() : '',
      wave: wave ? (wave.className || '') : '',
      text: (row.innerText || '').trim().slice(0, 80).replace(/\s+/g, ' '),
    };
  };
  return {
    rows: rows.map(pick),
    buttons: document.querySelectorAll('.record-icon.button-record').length,
    calls: (window.__ucRec && window.__ucRec.calls) || 0,
  };
})();
"#;

/// 来源：UnipusAI_Helper.py:?
pub const LINK_NODES_JS: &str = r#"
    const group = arguments[0];
    const nodes = [...group.querySelectorAll('.react-flow__node')];
    return nodes.map((node, index) => {
      const handle = node.querySelector('.react-flow__handle');
      return {
        i: index,
        id: node.getAttribute('data-id') || '',
        side: handle ? (handle.getAttribute('data-handlepos') || '') : '',
        text: (node.innerText || '').replace(/\s+/g, ' ').trim(),
      };
    });
    "#;

/// 来源：UnipusAI_Helper.py:?
pub const LINK_STUB_JS: &str = r#"
    if (!window.__unipusLinkStub) {
      window.__unipusLinkStub = true;
      const noop = function () { return false; };
      ['setPointerCapture', 'releasePointerCapture'].forEach((name) => {
        try { Element.prototype[name] = noop; } catch (e) {}
      });
      try { Element.prototype.hasPointerCapture = function () { return true; }; } catch (e) {}
    }
    return true;
    "#;

/// 来源：UnipusAI_Helper.py:?
pub const LINK_ONCE_JS: &str = r#"
    const group = arguments[0];
    const sourceId = String(arguments[1] || '');
    const targetId = String(arguments[2] || '');
    const steps = 12;
    const allNodes = [...group.querySelectorAll('.react-flow__node')];
    const nodeOf = (id) => allNodes.find((n) => (n.getAttribute('data-id') || '') === id);
    const sourceNode = nodeOf(sourceId);
    const targetNode = nodeOf(targetId);
    if (!sourceNode || !targetNode) return 'no-node';
    const sourceHandle = sourceNode.querySelector('.react-flow__handle');
    const targetHandle = targetNode.querySelector('.react-flow__handle');
    if (!sourceHandle || !targetHandle) return 'no-handle';
    const centerOf = (el) => {
      const box = el.getBoundingClientRect();
      return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
    };
    const from = centerOf(sourceHandle);
    const to = centerOf(targetHandle);
    const fire = (el, type, point, buttons) => {
      el.dispatchEvent(new MouseEvent(type, {
        bubbles: true, cancelable: true, composed: true,
        clientX: point.x, clientY: point.y,
        button: 0, buttons: buttons, view: window,
      }));
    };
    fire(sourceHandle, 'mousedown', from, 1);
    for (let step = 1; step <= steps; step++) {
      fire(sourceHandle, 'mousemove', {
        x: from.x + (to.x - from.x) * step / steps,
        y: from.y + (to.y - from.y) * step / steps,
      }, 1);
    }
    fire(targetHandle, 'mousemove', to, 1);
    fire(targetHandle, 'mouseup', to, 0);
    return 'ok';
    "#;

/// 来源：UnipusAI_Helper.py:?
pub const LINK_EDGES_JS: &str =
    r#"return arguments[0].querySelectorAll('.react-flow__edge').length;"#;

/// 来源：UnipusAI_Helper.py:?
pub const PAGE_SCORE_JS: &str = r#"
    const clean = t => (t || '').replace(/\s+/g, ' ').trim();
    const visible = e => {
        if (!e || !e.getClientRects().length) return false;
        const style = window.getComputedStyle ? window.getComputedStyle(e) : null;
        return !style || (style.visibility !== 'hidden' && style.visibility !== 'collapse');
    };
    const ignoreSel = 'nav, header, script, style, [class*="slider-menu"], [class*="pc-menu"], '
                    + '[class*="break-crumb"], [class*="breadcrumb"], [class*="pc-header"]';
    const texts = [];
    if (document.body) {
        const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
        let node;
        while ((node = walker.nextNode())) {
            const parent = node.parentElement;
            if (!parent || !visible(parent) || parent.closest(ignoreSel)) continue;
            const t = (node.nodeValue || '').trim();
            if (t) texts.push(t);
        }
    }
    const body = clean(texts.join(' '));

    const summary = body.match(/(?:最终得分|本次得分|得分|成绩|分数|总分)\s*[:：]?\s*(\d{1,3}(?:\.\d+)?)(?:\s*分)?(?![\u4e00-\u9fffA-Za-z0-9.])/)
                 || body.match(/(?<![\d.])(\d{1,3}(?:\.\d+)?)\s*分(?![\u4e00-\u9fffA-Za-z0-9])/);
    if (summary) return parseFloat(summary[1]);
    const scores = [];
    for (const el of document.querySelectorAll('.score_layout')) {
        if (!visible(el)) continue;
        const hit = clean(el.innerText).match(/(\d{1,3}(?:\.\d+)?)/);
        if (hit) scores.push(parseFloat(hit[1]));
    }
    if (!scores.length) return null;
    if (scores.length === 1) return scores[0];

    return Math.round(scores.reduce((a, b) => a + b, 0) / scores.length * 10) / 10;
"#;

/// 来源：UnipusAI_Helper.py:?
pub const TASK_PAGE_MARKER_JS: &str = r##"
        const name = (arguments[0] || '').trim();
        if (document.querySelector(
                '[data-question-id], [data-ipublish-question-group-type]')) {
            return true;
        }
        if (document.querySelector('.editor-content')) {
            return true;
        }
        if (location.hostname === 'ucontent.unipus.cn' &&
                /^#[/]course-v2:[^/]+[/]courseware[/]/.test(location.hash)) {
            const legacy = document.querySelectorAll(
                '.layoutBody-container, .layout-reply-container, .reply-wrap, '
                + '.question-common-abs-reply, .p-oral-aloud, .question-video-dub-pc');
            const loaded = el => {
                if (!el.getClientRects().length || el.closest('[aria-busy="true"]') ||
                        el.querySelector('.ant-spin-spinning, [aria-busy="true"]')) {
                    return false;
                }
                const text = (el.innerText || '').trim();
                if (/^(?:正在)?加载中[.。…]*$|^loading[.。…]*$/i.test(text)) {
                    return false;
                }
                return !!text || !!el.querySelector('img, audio, video, input, textarea');
            };
            if (Array.from(legacy).some(loaded)) {
                return true;
            }
        }
        if (document.querySelector(
                '.question-common-course-page, .pc-header-tabs-container, '
                + '.pc-header-tasks-container, .layout-container, '
                + '.layoutBody-container, .layout-reply-container, '
                + '.question-common-abs-reply, .question-common-abs-choice, '
                + '.question-common-abs-fill, .question-common-abs-banked-cloze, '
                + '.question-common-abs-dropdown, .p-oral-aloud, '
                + '.oral-study-sentence, .oral-paragraph-container, '
                + '.role-reply, .role-play-quiz, .question-video-dub-pc, '
                + '.vocabulary-wrapper, .vocaluarContaner, .vocContainer, '
                + '.ticket-view, [class*="questions--question"], '
                + '[class*="MultipleChoice--"], [class*="pclayout--main-"], '
                + '[class*="sequence-pc--"], [class*="utButtonStyle--toDoButton"], '
                + '.itest-section, iframe[src*="uexercise.unipus.cn"]')) {
            return true;
        }
        const players = document.querySelectorAll(
            '.video-js, .video-box, .question-video-player');
        if (!players.length) {
            return false;
        }
        if (!name) {
            return true;
        }
        const titles = Array.from(document.querySelectorAll(
            'h1, h2, h3, h4, [class*="taskTypeName"], '
            + '[class*="task-title"], [class*="taskTitle"]'));
        if (titles.some(el => (el.innerText || el.textContent || '').includes(name))) {
            return true;
        }
        return (document.title || '').includes(name);
    "##;

/// 来源：UnipusAI_Helper.py:?
pub const _PUBLISH_JINGDU_JS: &str = r#"
        const mode = arguments[0], closeTexts = arguments[1] || [], preOverlays = Number(arguments[2] || 0);
        const vis = el => {
            if (!el || !el.isConnected) return false;
            const r = el.getBoundingClientRect(), s = getComputedStyle(el);
            return r.width > 0 && r.height > 0 && s.display !== 'none' &&
                s.visibility !== 'hidden' && parseFloat(s.opacity || '1') > 0;
        };
        const visibleOverlays = () => [...document.querySelectorAll(
            '[role="dialog"], .ant-modal-wrap, .ant-drawer-open, .ipublish-modal'
        )].filter(vis);
        const findCloseText = () => ['button, [role="button"]', 'a, span, div'].reduce((hit, sel) => hit ||
            [...document.querySelectorAll(sel)].find(el => vis(el) && closeTexts.includes((el.innerText || '').trim())), null);
        if (mode === 'count_overlays') return visibleOverlays().length;
        if (mode === 'find_text') return findCloseText();
        if (mode === 'find_fallback') {
            const explicit = [...document.querySelectorAll('button, [role="button"], a, span, div')].find(el => {
                if (!vis(el)) return false;
                const lbl = (el.getAttribute('aria-label') || '') + ' ' + (el.getAttribute('title') || '');
                return lbl.includes('关闭精读') || lbl.includes('退出精读');
            });
            if (explicit) return explicit;
            const closeSel = 'button.ant-modal-close, button.ant-drawer-close, [aria-label="Close"], [aria-label="关闭"], [title="关闭"]';
            const overlays = visibleOverlays();
            for (let i = overlays.length - 1; i >= preOverlays; i--) {
                const btn = [...overlays[i].querySelectorAll(closeSel)].find(vis);
                if (btn) return btn;
            }
            return null;
        }
        if (findCloseText() || visibleOverlays().length > preOverlays) return false;
        return [...document.querySelectorAll('[data-ipublish-question-group-type="rich_text_read_group"]')].some(g => {
            const byAttr = g.querySelector('[data-marker-progress-node="jingdukewen"]');
            const btn = (byAttr && vis(byAttr) && !closeTexts.some(t => (byAttr.innerText || '').includes(t)))
                ? byAttr
                : ['button, [role="button"]', 'div, span'].reduce((hit, sel) => hit ||
                    [...g.querySelectorAll(sel)].find(el => vis(el) && (el.innerText || '').trim() === '打开精读模式'), null);
            if (!btn) return false;
            const r = btn.getBoundingClientRect(), cx = r.left + r.width / 2, cy = r.top + r.height / 2;
            if (cx < 0 || cy < 0 || cx > window.innerWidth || cy > window.innerHeight) return false;
            const topEl = document.elementFromPoint(cx, cy);
            return !!topEl && (topEl === btn || btn.contains(topEl) || topEl.contains(btn));
        });
    "#;

/// 来源：UnipusAI_Helper.py:?
pub const _HAS_REQUIRED_IMAGE_JS: &str = r#"
        const choiceEls = arguments[0] || [];
        const okDim = (el) => {
            if (!el || typeof el.getBoundingClientRect !== 'function') return false;
            try {
                const st = window.getComputedStyle && window.getComputedStyle(el);
                if (st && (st.display === 'none' || st.visibility === 'hidden')) return false;
            } catch (e) {}
            const r = el.getBoundingClientRect();
            return !!r && Number.isFinite(r.width) && Number.isFinite(r.height) && Math.min(r.width, r.height) >= 40;
        };
        return choiceEls.some(root => !!(root && root.querySelectorAll
            && [...root.querySelectorAll('img[src], img[data-src]')].some(okDim)));
    "#;

/// 来源：unipus_helper/android_driver.py:?
pub const _FIND_JS: &str = r#"
/* unipus:find */
const root = arguments[0] || document, by = arguments[1], value = String(arguments[2]);
let nodes;
try {
    if (by === 'css selector') nodes = Array.from(root.querySelectorAll(value));
    else if (by === 'xpath') {
        const doc = root.ownerDocument || root;
        const result = doc.evaluate(value, root, null, XPathResult.ORDERED_NODE_SNAPSHOT_TYPE, null);
        nodes = Array.from({length:result.snapshotLength}, (_, i) => result.snapshotItem(i));
        if (nodes.some(node => node.nodeType !== 1)) throw new Error('XPath must select elements');
    } else if (by === 'id') nodes = Array.from(root.querySelectorAll('[id]')).filter(el => el.id === value);
    else if (by === 'name') nodes = Array.from(root.querySelectorAll('[name]')).filter(el => el.getAttribute('name') === value);
    else if (by === 'tag name') nodes = Array.from(root.querySelectorAll(value));
    else if (by === 'class name') {
        if (!value || /\s/.test(value)) throw new Error('Compound class names are not supported');
        nodes = Array.from(root.querySelectorAll('[class]')).filter(el => el.classList.contains(value));
    } else if (by === 'link text' || by === 'partial link text') {
        nodes = Array.from(root.querySelectorAll('a')).filter(el => {
            const text = (el.innerText || '').trim();
            return by === 'link text' ? text === value : text.includes(value);
        });
    } else throw new Error('Unsupported locator strategy: ' + by);
} catch (cause) {
    const error = new Error(cause.message); error.name = 'InvalidSelectorException'; throw error;
}
return nodes;
"#;

/// 来源：unipus_helper/android_driver.py:?
pub const _SEND_KEYS_JS: &str = r#"
/* unipus:send-keys */
const el = arguments[0], values = arguments[1], clearOnly = arguments[2];
const fail = message => { const error = new Error(message); error.name='ElementNotInteractableException'; throw error; };
if (!el || !el.isConnected) { const e = new Error('Element is detached'); e.name='StaleElementReferenceException'; throw e; }
if (el.disabled || el.readOnly) fail('The input is disabled or readonly');
el.focus();
const editable = el.isContentEditable;
const textControl = el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement;
const read = () => editable ? (el.textContent || '') : textControl ? String(el.value || '') : '';
const write = (value, data, inputType) => {
    if (editable) el.textContent = value;
    else if (textControl) {
        const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
        const setter = Object.getOwnPropertyDescriptor(proto, 'value').set;
        setter.call(el, value);
    } else fail('This element does not accept text');
    let event;
    try { event = new InputEvent('input', {bubbles:true, composed:true, data:data, inputType:inputType}); }
    catch (_) { event = new Event('input', {bubbles:true, composed:true}); }
    el.dispatchEvent(event);
};
let start = textControl && typeof el.selectionStart === 'number' ? el.selectionStart : read().length;
let end = textControl && typeof el.selectionEnd === 'number' ? el.selectionEnd : start;
const select = () => { if (textControl && typeof el.setSelectionRange === 'function') { try { el.setSelectionRange(start, end); } catch (_) {} } };
const insert = (text, inputType='insertText') => {
    const before = read();
    write(before.slice(0, start) + text + before.slice(end), text, inputType);
    start += text.length; end = start; select();
};
if (clearOnly) {
    write('', null, 'deleteContentBackward'); start = end = 0; select();
    el.dispatchEvent(new Event('change', {bubbles:true, composed:true}));
    return true;
}
let ctrl=false, shift=false, alt=false, meta=false;
const special = {'\ue003':'Backspace','\ue004':'Tab','\ue005':'Clear','\ue006':'Enter','\ue007':'Enter','\ue00b':'Pause','\ue00c':'Escape','\ue00d':' ','\ue010':'End','\ue011':'Home','\ue012':'ArrowLeft','\ue013':'ArrowUp','\ue014':'ArrowRight','\ue015':'ArrowDown','\ue017':'Delete'};
for (const value of values) for (const char of String(value)) {
    if (char === '\ue009') { ctrl=true; continue; }
    if (char === '\ue008') { shift=true; continue; }
    if (char === '\ue00a') { alt=true; continue; }
    if (char === '\ue03d') { meta=true; continue; }
    if (char === '\ue000') { ctrl=shift=alt=meta=false; continue; }
    const key = special[char] || char;
    const options = {key:key, bubbles:true, cancelable:true, composed:true, ctrlKey:ctrl, shiftKey:shift, altKey:alt, metaKey:meta};
    const allowed = el.dispatchEvent(new KeyboardEvent('keydown', options));
    if (allowed) {
        if ((ctrl || meta) && key.toLowerCase() === 'a') { start=0; end=read().length; select(); }
        else if (ctrl || meta || alt) { /* shortcut handlers received the event */ }
        else if (key === 'Backspace' || key === 'Delete') {
            if (start === end) {
                const value=read();
                if (key === 'Backspace') start=Math.max(0,start-(start>1 && value.codePointAt(start-2)>0xffff?2:1));
                else end=Math.min(value.length,end+(value.codePointAt(end)>0xffff?2:1));
            }
            insert('', key === 'Backspace' ? 'deleteContentBackward' : 'deleteContentForward');
        } else if (key === 'Clear') { start=0; end=read().length; insert('','deleteContentBackward');
        } else if (key === 'Home') { start=end=0; select(); }
        else if (key === 'End') { start=end=read().length; select(); }
        else if (key === 'ArrowLeft' || key === 'ArrowRight') {
            start=end=Math.max(0,Math.min(read().length,(key==='ArrowLeft'?start-1:end+1))); select();
        } else if (key === 'Tab') {
            const focusable=Array.from(document.querySelectorAll('input,textarea,select,button,a[href],[tabindex]'))
                .filter(node => !node.disabled && node.tabIndex >= 0 && node.getClientRects().length);
            const index=focusable.indexOf(el), step=shift?-1:1;
            if (focusable.length) focusable[(index+step+focusable.length)%focusable.length].focus();
        } else if (key === 'Enter') {
            el.dispatchEvent(new KeyboardEvent('keypress', options));
            if (editable || el instanceof HTMLTextAreaElement) insert('\n','insertLineBreak');
            else if (el.form && typeof el.form.requestSubmit === 'function') el.form.requestSubmit();
            else if (el.matches('button,input[type=button],input[type=submit]')) el.click();
        } else if (key === ' ' && !editable && !textControl && typeof el.click === 'function') el.click();
        else if (key === ' ' || (!special[char] && !(char.codePointAt(0) >= 0xe000 && char.codePointAt(0) <= 0xf8ff))) {
            el.dispatchEvent(new KeyboardEvent('keypress', options)); insert(key);
        } else if (!special[char]) {
            const error=new Error('Unsupported private-use keyboard code'); error.name='UnsupportedCommandException'; throw error;
        }
    }
    el.dispatchEvent(new KeyboardEvent('keyup', options));
}
if (textControl || editable) el.dispatchEvent(new Event('change', {bubbles:true, composed:true}));
return true;
"#;

/// 来源：unipus_helper/android_driver.py:?
pub const _FRAME_PROBE_JS: &str = r#"
/* unipus:frame-probe */
const element=arguments[0], nonce=arguments[1], timeout=arguments[2];
if (!element || !element.contentWindow || !/^(IFRAME|FRAME)$/.test(element.tagName)) {
    const error=new Error('The selected element is not a frame'); error.name='NoSuchFrameException'; throw error;
}
return new Promise((resolve,reject) => {
    let timer, retry, finished=false;
    const finish = (error, frame) => {
        if (finished) return;
        finished=true;
        clearTimeout(timer); clearInterval(retry);
        window.removeEventListener('message',listener);
        if (error) reject(error); else resolve(frame);
    };
    const fail = message => {
        const error=new Error(message); error.name='NoSuchFrameException'; finish(error);
    };
    const listener = event => {
        const data=event.data;
        if (event.source !== element.contentWindow || !data || data.__unipus_frame_reply__ !== nonce) return;
        if (!data.frame || typeof data.frame !== 'string') {
            fail('The frame did not provide an automation identity');
        } else finish(null,data.frame);
    };
    const probe = () => {
        if (finished) return;
        try {
            if (!element.contentWindow) { fail('The frame browsing context is unavailable'); return; }
            element.contentWindow.postMessage({__unipus_frame_probe__:nonce}, '*');
        } catch (error) {
            fail('The frame automation probe could not be delivered');
        }
    };
    window.addEventListener('message',listener);
    timer=setTimeout(() => fail('The frame automation handshake timed out'),timeout);
    retry=setInterval(probe,50);
    probe();
});
"#;

/// 来源：unipus_helper/android_selenium.py:?
pub const _POINTER_JS: &str = r#"
const el = arguments[0], kind = arguments[1];
if (!el || !el.isConnected) { const e = new Error('Element is detached'); e.name = 'StaleElementReferenceException'; throw e; }
el.scrollIntoView({block:'nearest', inline:'nearest'});
const r = el.getBoundingClientRect();
const opts = {bubbles:true, cancelable:true, composed:true, view:window,
    clientX:r.left+r.width/2, clientY:r.top+r.height/2, button:0,
    buttons:kind==='hold' || (kind==='move' && !!window.__unipusAndroidDrag) ? 1 : 0};
const mouse = name => el.dispatchEvent(new MouseEvent(name, opts));
const pointer = name => { if (typeof PointerEvent !== 'undefined') el.dispatchEvent(new PointerEvent(name, {...opts, pointerId:1, pointerType:'mouse', isPrimary:true})); };
if (kind === 'hold') {
    if (typeof DataTransfer === 'undefined' || typeof DragEvent === 'undefined') {
        const e = new Error('This WebView does not expose HTML drag events'); e.name = 'UnsupportedCommandException'; throw e;
    }
    window.__unipusAndroidDrag = {source:el, data:new DataTransfer()};
    pointer('pointerdown'); mouse('mousedown');
    el.dispatchEvent(new DragEvent('dragstart', {...opts, dataTransfer:window.__unipusAndroidDrag.data}));
} else if (kind === 'move') {
    pointer('pointermove'); mouse('mouseover'); mouse('mousemove');
    const drag = window.__unipusAndroidDrag;
    if (drag) {
        el.dispatchEvent(new DragEvent('dragenter', {...opts, dataTransfer:drag.data}));
        el.dispatchEvent(new DragEvent('dragover', {...opts, dataTransfer:drag.data}));
    }
} else if (kind === 'release') {
    const drag = window.__unipusAndroidDrag;
    if (drag) {
        el.dispatchEvent(new DragEvent('drop', {...opts, dataTransfer:drag.data}));
        drag.source.dispatchEvent(new DragEvent('dragend', {...opts, dataTransfer:drag.data}));
        delete window.__unipusAndroidDrag;
    }
    pointer('pointerup'); mouse('mouseup');
} else if (kind === 'cancel') {
    pointer('pointercancel'); mouse('mouseup');
    delete window.__unipusAndroidDrag;
}
return true;
"#;

/// 来源：unipus_helper/course_catalog.py:?
pub const READ_TASKS_JS: &str = r#"
        const clean = t => (t || '').replace(/\s+/g, ' ').trim();
        const all = [...document.querySelectorAll(
            '[class*="taskItemInnerLayout"], [class*="nodeItemInnerLayout"]')];
        const out = [];
        all.forEach((el, index) => {

          if (!el.getClientRects().length) return;
          const nameEl = el.querySelector('[class*="taskTypeName"], [class*="nodeTypeName"]');
          const statusEl = el.querySelector(
              '[class*="nodePassStateTip"], [class*="taskPassStateTip"], [class*="PassStateTip"], [class*="passStateTip"]'
          ) || el.querySelector('[class*="taskStateContainer"], [class*="nodeStateContainer"]');
          const requireEl = el.querySelector('[class*="taskRequireIcon"], [class*="nodeRequireIcon"]');
          const path = [];
          let p = el;
          while ((p = p.parentElement)) {
            const head = p.querySelector(':scope > .ant-collapse-header');
            if (head) {
              const text = clean(head.innerText).replace(/必修|选修/g, '').trim();
              if (text) path.unshift(text);
            }
          }
          out.push({
            index,
            name: clean(nameEl && nameEl.innerText),
            status: clean(statusEl && statusEl.innerText),
            compulsory: !!requireEl,
            section: path.join(' / ')
          });
        });
        return out;
    "#;

/// 来源：unipus_helper/course_catalog.py:?
pub const UNIT_LABEL_JS: &str = r#"
        const el = arguments[0];
        const node = el.querySelector('[class*="unitName"], [class*="richName"], [class*="name-item"]');
        const title = node && (node.getAttribute('title') || node.innerText);
        return (title || el.innerText || '').replace(/\s+/g, ' ').trim();
    "#;

/// 来源：unipus_helper/course_catalog.py:?
pub const UNIT_PANEL_NAME_JS: &str = r#"
        const visible = el => !!el && !!el.getClientRects().length;
        const node = [...document.querySelectorAll(
            '[class*="unitNameLabel"], [class*="unitName__"], [class*="unitTitle"]')]
            .find(el => visible(el) && !el.closest('[class*="unitTabScrollContainer"]') && (el.innerText || '').trim());
        return node ? (node.innerText || '').replace(/\s+/g, ' ').trim() : '';
    "#;

/// 来源：unipus_helper/course_catalog.py:?
pub const VISIBLE_STATUS_PENDING_JS: &str = r#"
        const clean = t => (t || '').replace(/\s+/g, ' ').trim();
        const visible = el => !!el && !!el.getClientRects().length;
        const isPlaceholderStatus = s => !s || /^(已锁定|加载中\.{0,3}|loading\.{0,3}|locked)$/i.test(s);
        if ([...document.querySelectorAll('.ant-spin-spinning, [aria-busy="true"]')].some(visible)) {
            return true;
        }
        const tasks = [...document.querySelectorAll(
            '[class*="taskItemInnerLayout"], [class*="nodeItemInnerLayout"]')]
            .filter(visible);
        if (!tasks.length) return true;
        return tasks.every(el => {
            const tip = el.querySelector(
                '[class*="nodePassStateTip"], [class*="taskPassStateTip"], [class*="PassStateTip"], [class*="passStateTip"]'
            ) || el.querySelector('[class*="taskStateContainer"], [class*="nodeStateContainer"]');
            return isPlaceholderStatus(clean(tip && tip.innerText));
        });
    "#;

/// 来源：unipus_helper/task_grading.py:?
pub const READ_GRADING_JS: &str = r#"
    const resource = arguments[0], units = arguments[1];
    const done = arguments[arguments.length - 1];
    if (location.origin !== 'https://ucloud.unipus.cn' || !/^\d+$/.test(resource)) {
        done({units: [], failed: units.length});
        return;
    }
    const read = key => {
        try { return JSON.parse(localStorage.getItem(key) || '{}') || {}; }
        catch (_) { return {}; }
    };
    const legacy = read('__token'), portal = read('PORTAL_STATE_PERSISTENT');
    const jwt = legacy.jwt || portal.Authorization || (portal.tokenInfo || {}).jwt;
    const headers = jwt ? {Authorization: jwt} : {};
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 12000);
    const get = async path => {
        const response = await fetch(path, {
            headers, credentials: 'same-origin', signal: controller.signal
        });
        if (!response.ok) throw new Error('records unavailable');
        const body = await response.json();
        if (body.code !== 1 || body.success === false || !body.value)
            throw new Error('records unavailable');
        return body.value;
    };
    (async () => {
        try {
            const {userInfo: user} = await get('/api/account/user/info');
            if (!user || !user.appUserId || !user.ssoId) throw new Error('no user');
            const results = await Promise.all(units.map(async unit => {
                try {
                    const query = new URLSearchParams({
                        id: resource, nodeId: unit,
                        appUserId: user.appUserId, ssoId: user.ssoId
                    });
                    const value = await get(
                        '/api/tla/learningDetail/studyRecord/unitTaskSituation?' + query);
                    if (!Array.isArray(value.list)) throw new Error('no tree');
                    return {unit_id: unit, tree: value.list};
                } catch (_) { return null; }
            }));
            done({units: results.filter(Boolean), failed: results.filter(x => !x).length});
        } catch (_) {
            done({units: [], failed: units.length});
        } finally { clearTimeout(timer); }
    })();
"#;
