// UI smoke tests: plain node, no dependencies, no browser, no server.
//
// One command from the repo root:  node tests\js-smoke.mjs
// Exit code 0 = all good, 1 = at least one failure (each printed).
//
// Three jobs:
//   1. node --check on every ui\js\*.js plus ui\editor.js.
//   2. The route contract (imported from route-contract.mjs): every
//      /app/... the page calls is one src\serve.rs / src\editor.rs answers.
//   3. Pure-helper tests: the page files are loaded in a vm sandbox with
//      stubbed document/window globals (nothing touches a real window or
//      the network), and the helpers that need no DOM are called for real.
//
// The load-gate note in AGENTS.md is about cargo; this script is node only
// and is safe to run anywhere.

import { readFileSync, readdirSync, existsSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { spawnSync } from 'node:child_process';
import vm from 'node:vm';
import { check as routeCheck } from './route-contract.mjs';

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..');

let pass = 0, fail = 0;
const bad = [];
function ok(name, cond) {
  if (cond) pass++;
  else { fail++; bad.push(name); console.log(`FAIL ${name}`); }
}
function eq(name, got, want) {
  const g = JSON.stringify(got), w = JSON.stringify(want);
  ok(`${name} (got ${g}, want ${w})`, g === w);
}
function near(name, got, want) {
  ok(`${name} (got ${got}, want ~${want})`, Math.abs(got - want) < 1e-9);
}
const section = name => console.log(`-- ${name}`);

// ------------------------------------------------------------------ sandbox
function makeSandbox() {
  const el = () => ({
    style: { setProperty() {} }, dataset: {}, classList: { add() {}, remove() {}, toggle() {}, contains: () => false },
    addEventListener() {}, append() {}, querySelector: () => null, querySelectorAll: () => [],
    getAttribute: () => null, setAttribute() {}, removeAttribute() {}, closest: () => null, matches: () => false,
  });
  const sandbox = {
    console, setTimeout, clearTimeout,
    window: {},
    location: { search: '' },
    document: {
      addEventListener() {}, querySelector: () => null, querySelectorAll: () => [],
      activeElement: null, body: el(), documentElement: el(), hidden: false,
      createElement: () => el(), createTextNode: t => ({ textContent: t }),
    },
    matchMedia: () => ({ matches: false, addEventListener: () => {} }),
    MutationObserver: class { observe() {} disconnect() {} },
    AbortController, AbortSignal,
    fetch: async () => { throw new Error('no network in smoke tests'); },
    requestAnimationFrame: () => 0,
    innerWidth: 1280,
    localStorage: { getItem: () => null, setItem() {}, removeItem() {} },
    lsGet: () => null, lsSet() {},
    S: null, // the page's settings global; tests set it per case
    // panels.js wires buttons at load time; a stub element / empty list is
    // enough for it to load (its helpers are what get tested, not the wiring).
    $: () => el(), $$: () => [],
    addEventListener() {}, removeEventListener() {},
    rove() {}, // widgets.js helper panels.js calls at load time
  };
  return sandbox;
}

/** Load one page file into a fresh sandbox; the appended shim exports names. */
function load(rel, exportNames, extraShim = '', sandbox = makeSandbox()) {
  const code = readFileSync(join(ROOT, rel), 'utf8');
  const ctx = vm.createContext(sandbox);
  const shim = `\n;globalThis.__x = { ${exportNames.join(', ')} }; ${extraShim}\n`;
  new vm.Script(code + shim, { filename: rel }).runInContext(ctx, { timeout: 5000 });
  return { x: sandbox.__x, sandbox };
}

const sleep = ms => new Promise(r => setTimeout(r, ms));

// ------------------------------------------------------------- 1. syntax
section('syntax (node --check)');
{
  const files = [];
  const jsDir = join(ROOT, 'ui', 'js');
  if (existsSync(jsDir)) for (const n of readdirSync(jsDir).filter(n => n.endsWith('.js')).sort()) files.push(join('ui', 'js', n));
  if (existsSync(join(ROOT, 'ui', 'editor.js'))) files.push('ui/editor.js');
  ok(`found page JS files (got ${files.length}, want >= 10)`, files.length >= 10);
  for (const rel of files) {
    const r = spawnSync(process.execPath, ['--check', join(ROOT, rel)], { encoding: 'utf8' });
    ok(`node --check ${rel}${r.stderr ? ': ' + r.stderr.split('\n')[0] : ''}`, r.status === 0);
  }
  console.log(`   ${files.length} files checked`);
}

// ------------------------------------------------------- 2. route contract
section('route contract');
{
  const r = routeCheck(ROOT);
  for (const p of r.problems) ok(`sanity: ${p}`, false);
  for (const m of r.missing) ok(`${m.file} -> ${m.path} is served`, false);
  ok(`all ${r.called.size} called addresses served (${r.served.size} routes, ${r.files.length} files)`,
    r.missing.length === 0 && r.problems.length === 0);
}

// -------------------------------------------------------- 3. pure helpers
section('core.js helpers');
try {
  const { x, sandbox } = load('ui/js/core.js',
    ['chansOf', 'asioChans', 'isAsio', 'chText', 'initials', 'level', 'fmtDb', 'db', 'ago', 'splitName', 'pathName', 'throttle', 'throttleBy'],
    'globalThis.__setPaths = v => { PATHS = v; };');
  // chansOf: '' is 1/2, left/right are 1 and 2, '3/4' is channels 3 and 4.
  eq('chansOf("")', x.chansOf(''), [1, 2]);
  eq('chansOf(null)', x.chansOf(null), [1, 2]);
  eq('chansOf("left")', x.chansOf('left'), [1]);
  eq('chansOf("right")', x.chansOf('right'), [2]);
  eq('chansOf("3")', x.chansOf('3'), [3]);
  eq('chansOf("3/4")', x.chansOf('3/4'), [3, 4]);
  eq('chansOf("bogus")', x.chansOf('bogus'), null);
  eq('chansOf("1/2/3")', x.chansOf('1/2/3'), null);
  // asioChans / isAsio / chText
  eq('asioChans("asio: Card 1/2")', x.asioChans('asio: Card 1/2'), [1, 2]);
  eq('asioChans("Speakers")', x.asioChans('Speakers'), null);
  eq('asioChans("")', x.asioChans(''), null);
  ok('isAsio("ASIO: X")', x.isAsio('ASIO: X') === true);
  ok('isAsio("Speakers")', x.isAsio('Speakers') === false);
  ok('isAsio(null)', x.isAsio(null) === false);
  eq('chText([1,2])', x.chText([1, 2]), '1/2');
  // initials
  eq('initials("Bass Drum")', x.initials('Bass Drum'), 'BD');
  eq('initials("")', x.initials(''), '?');
  eq('initials(null)', x.initials(null), '?');
  eq('initials("a")', x.initials('a'), 'A');
  eq('initials("x y z") keeps two', x.initials('x y z'), 'XY');
  // level: 0..1 over -60..0 dB
  eq('level(0)', x.level(0), 0);
  eq('level(-1)', x.level(-1), 0);
  eq('level(1)', x.level(1), 1);
  near('level(0.001) is the -60 dB floor', x.level(0.001), 0);
  near('level(0.01)', x.level(0.01), 1 / 3);
  // fmtDb / db
  eq('fmtDb(0)', x.fmtDb(0), '0.0 dB');
  eq('fmtDb(-0.01) snaps to 0', x.fmtDb(-0.01), '0.0 dB');
  eq('fmtDb(6)', x.fmtDb(6), '+6.0 dB');
  eq('fmtDb(-6)', x.fmtDb(-6), '-6.0 dB');
  eq('db(0)', x.db(0), 'Off');
  eq('db(1)', x.db(1), '0.0 dB');
  eq('db(2)', x.db(2), '+6.0 dB');
  // ago
  eq('ago(30)', x.ago(30), '30 s');
  eq('ago(60)', x.ago(60), '1 min');
  eq('ago(150)', x.ago(150), '2 min');
  eq('ago(3600)', x.ago(3600), '1 h 0 min');
  eq('ago(7500)', x.ago(7500), '2 h 5 min');
  // splitName / pathName, with and without the PATHS table from /app/devices
  eq('splitName plain parens', x.splitName('Speakers (High Definition Audio)'), ['Speakers', 'High Definition Audio']);
  eq('splitName strips channel count', x.splitName('USB Mic (2- USB Audio)'), ['USB Mic', 'USB Audio']);
  eq('splitName no parens', x.splitName('Plain'), ['Plain', '']);
  eq('splitName asio, no PATHS', x.splitName('asio: Etcher 1/2'), ['Etcher out 1/2', 'Etcher out 1/2']);
  eq('splitName asio, no channels', x.splitName('asio: Etcher'), ['Etcher inputs', 'pick the channels below']);
  sandbox.__setPaths({
    inputs: [], outputs: [
      { first: 1, count: 2, name: 'Cable in 1/2' },
      { first: 3, count: 2, name: 'Hardware 3/4' },
    ],
  });
  eq('pathName exact pair', x.pathName('out', [1, 2]), 'Cable in 1/2');
  eq('pathName single in cable pair is left', x.pathName('out', [1]), 'Cable in 1');
  eq('pathName single in hardware pair names its channel', x.pathName('out', [4]), 'Hardware 4');
  eq('splitName asio via PATHS', x.splitName('asio: Etcher 3/4'), ['Hardware 3/4', 'Etcher out 3/4']);
  sandbox.__setPaths(null);
  // throttle: first call now, later calls coalesce to the latest args
  const seen = [];
  const t = x.throttle(v => seen.push(v), 80);
  t('a'); t('b'); t('c');
  eq('throttle fires first call at once', seen, ['a']);
  await sleep(160);
  eq('throttle fires the latest call after the wait', seen, ['a', 'c']);
  // throttleBy: one throttle per key, so two targets never lose each other
  const byKey = [];
  const g = x.throttleBy(k => k, (k, v) => byKey.push(`${k}:${v}`), 80);
  g('x', 1); g('y', 2);
  eq('throttleBy fires each key at once', byKey, ['x:1', 'y:2']);
} catch (e) { ok(`core.js loads and runs (${e.message})`, false); }

section('keys.js keyName');
try {
  const { x } = load('ui/js/keys.js', ['keyName']);
  const kn = (code, key, mods = {}) => x.keyName({ code, key, ...mods });
  eq('keyName KeyA', kn('KeyA', 'a'), 'A');
  eq('keyName Ctrl+KeyA', kn('KeyA', 'a', { ctrlKey: true }), 'Ctrl+A');
  eq('keyName Digit1', kn('Digit1', '1'), '1');
  eq('keyName Numpad5', kn('Numpad5', '5'), '5');
  eq('keyName Comma', kn('Comma', ','), ',');
  eq('keyName Space', kn('Space', ' '), 'Space');
  eq('keyName Alt+NumpadEnter', kn('NumpadEnter', 'Enter', { altKey: true }), 'Alt+Enter');
  eq('keyName falls back to e.key', kn('F5', 'F5'), 'F5');
  eq('keyName Shift+KeyA', kn('KeyA', 'A', { shiftKey: true }), 'Shift+A');
} catch (e) { ok(`keys.js loads and runs (${e.message})`, false); }

section('keys.js shortcut conflicts');
try {
  const { x } = load('ui/js/keys.js', ['keyOwner', 'keyRowById'],
    `KEY_OVER = (() => {
      lsGet = () => JSON.stringify({
        'sets.save': ['F9'], 'sets.open': ['Ctrl+S', 'Ctrl+=', 'F9', 'F10'],
        'sets.new': ['Ctrl+S'],
      });
      return keyOverRead();
    })();
    KEYMAP = keymapBuild();
    __x.owner = key => KEYMAP.get(key)?.id;
    __x.resetSave = () => { delete KEY_OVER['sets.save']; KEYMAP = keymapBuild(); };`);
  eq('a changed default stays reserved for reset', x.keyOwner('Ctrl+S', x.keyRowById('sets.open')).id, 'sets.save');
  eq('a zoom shortcut stays reserved', x.keyOwner('Ctrl+=', x.keyRowById('sets.open')).label, 'Zoom in');
  eq('duplicate stored chords keep the first owner', x.owner('F9'), 'sets.save');
  eq('a valid chord survives invalid entries in the same override', x.owner('F10'), 'sets.open');
  eq('an override with only invalid chords falls back to its default', x.owner('Ctrl+N'), 'sets.new');
  ok('reserved default is inactive while its owner uses a custom chord', !x.owner('Ctrl+S'));
  x.resetSave();
  eq('reset restores the original owner of the default chord', x.owner('Ctrl+S'), 'sets.save');
} catch (e) { ok(`keys.js validates stored shortcuts (${e.message})`, false); }

section('keys.js Delete routing');
try {
  const sandbox = makeSandbox();
  const deleted = [];
  let keydown;
  sandbox.document.addEventListener = (type, handler, capture) => {
    if (type === 'keydown' && !capture) keydown = handler;
  };
  Object.assign(sandbox, {
    POPUP: false, BUBBLE: false, SM: { data: {}, tab: 'session' }, DSEL: null,
    $: () => ({ classList: { contains: name => name === 'on' } }),
    typingIn: () => false, closeMenu() {},
    deleteSelected: () => deleted.push('track'),
    deleteDevice: () => { deleted.push('device'); return true; },
  });
  load('ui/js/keys.js', [], '', sandbox);
  const pressDelete = (...ancestors) => keydown({
    code: 'Delete', key: 'Delete',
    target: { closest: selectors => selectors.split(',').some(selector => ancestors.includes(selector.trim())) },
    preventDefault() {},
  });
  pressDelete('[role=slider]');
  eq('a focused mixer slider protects the selected track', deleted, []);
  sandbox.DSEL = 'device';
  pressDelete('[role=slider]');
  eq('a focused mixer slider protects the selected device', deleted, []);
  pressDelete('#devBody');
  eq('Delete still removes a selected device from its panel', deleted, ['device']);
  sandbox.DSEL = null;
  pressDelete('.strip');
  eq('Delete still removes a selected track from its strip', deleted, ['device', 'track']);
} catch (e) { ok(`keys.js routes Delete (${e.message})`, false); }

section('controls.js send keyboard editing');
try {
  const sandbox = makeSandbox();
  sandbox.performance = { now: () => 1 };
  sandbox.h = (tag, attrs = {}, ...children) => {
    const listeners = {};
    const part = { style: {}, dataset: {}, setAttribute() {}, replaceWith() {} };
    return {
      ...part, ...attrs, listeners, firstChild: children[0] || part,
      querySelector: () => ({ ...part, firstChild: part }),
      addEventListener: (type, handler) => { listeners[type] = handler; },
      focus() {}, select() {}, setSelectionRange() {},
    };
  };
  const { x } = load('ui/js/controls.js', ['knob', 'sendBar'], '', sandbox);
  function press(control, key, mods = {}) {
    const event = { key, target: control, defaultPrevented: false, preventDefault() { this.defaultPrevented = true; }, stopPropagation() {}, ...mods };
    control.listeners.keydown(event);
    return event.defaultPrevented;
  }
  for (const [name, makeControl] of [['wide knob', x.knob], ['narrow bar', x.sendBar]]) {
    const levels = [];
    const control = makeControl({ label: 'A', def: 1, text: String, toPos: Number, parse: Number, onInput: level => levels.push(level) });
    ok(`${name} leaves Enter on its routing button alone`, !press(control, 'Enter', { target: control.firstChild }) && !control._ed);
    ok(`${name} leaves label key presses out of the level editor`, !press(control, 'Delete', { target: control.firstChild }) && !levels.length);
    ok(`${name} leaves a modified number shortcut alone`, !press(control, '0', { ctrlKey: true }) && !control._ed);
    ok(`${name} consumes 0 before the track mute shortcut`, press(control, '0'));
    eq(`${name} seeds the editor with 0`, control._ed.value, '0');
    press(control._ed, 'Enter');
    eq(`${name} commits the send edit`, levels, [0]);
    for (const key of ['Enter', 'F2']) {
      ok(`${name} opens the current value with ${key}`, press(control, key) && control._ed.value === '0');
      press(control._ed, 'Escape');
    }
    eq(`${name} cancels without changing the send`, levels, [0]);
    ok(`${name} leaves Ctrl+Enter to Stop Clip`, !press(control, 'Enter', { ctrlKey: true }) && !control._ed);
    ok(`${name} leaves Alt+F2 to other shortcuts`, !press(control, 'F2', { altKey: true }) && !control._ed);
  }
} catch (e) { ok(`send controls handle keyboard editing (${e.message})`, false); }

section('controls.js knob geometry');
try {
  const { x } = load('ui/js/controls.js', ['kpt', 'arc']);
  eq('kpt(0) is top centre', x.kpt(0), ['18.00', '5.00']);
  eq('kpt(90) is right centre', x.kpt(90), ['30.00', '17.00']);
  eq('arc of nothing is empty', x.arc(10, 10), '');
  eq('arc under half a degree is empty', x.arc(0, 0.4), '');
  ok('arc(0,90) starts at top and sweeps short way', /^M18\.00 5\.00A12 12 0 0 1 /.test(x.arc(0, 90)));
  eq('arc swaps reversed ends', x.arc(90, 0), x.arc(0, 90));
  ok('arc over 180 takes the large-arc flag', x.arc(-135, 135).includes(' 1 1 '));
} catch (e) { ok(`controls.js loads and runs (${e.message})`, false); }

section('strip.js fmtLen');
try {
  const { x } = load('ui/js/strip.js', ['fmtLen']);
  eq('fmtLen(0)', x.fmtLen(0), '0:00');
  eq('fmtLen(9)', x.fmtLen(9), '0:09');
  eq('fmtLen(65)', x.fmtLen(65), '1:05');
  eq('fmtLen(600)', x.fmtLen(600), '10:00');
  eq('fmtLen(3599)', x.fmtLen(3599), '59:59');
} catch (e) { ok(`strip.js loads and runs (${e.message})`, false); }

section('meters.js fall/hold speeds');
try {
  const { x, sandbox } = load('ui/js/meters.js', ['meterFall', 'meterHold']);
  eq('meterFall with no settings', x.meterFall(), 0.9);
  eq('meterHold with no settings', x.meterHold(), 1500);
  sandbox.S = { meter_fall: 'slow', meter_hold: 'off' };
  eq('meterFall slow', x.meterFall(), 0.45);
  eq('meterHold off', x.meterHold(), 0);
  sandbox.S = { meter_fall: 'fast', meter_hold: 'long' };
  eq('meterFall fast', x.meterFall(), 1.8);
  eq('meterHold long', x.meterHold(), 3000);
  sandbox.S = { meter_fall: 'bogus', meter_hold: 'always' };
  eq('meterFall unknown falls back', x.meterFall(), 0.9);
  eq('meterHold always', x.meterHold(), Infinity);
  sandbox.S = { meter_hold: 'bogus' };
  eq('meterHold unknown falls back', x.meterHold(), 1500);
} catch (e) { ok(`meters.js loads and runs (${e.message})`, false); }

section('meters.js popup visibility');
{
  const sandbox = makeSandbox();
  const listeners = {};
  const calls = [];
  Object.assign(sandbox, {
    POPUP: true, BUBBLE: false, PV: { kind: '' },
    EventSource: class { constructor() { calls.push('stream'); } },
    requestAnimationFrame: () => calls.push('draw'),
  });
  sandbox.document.addEventListener = (name, fn) => { listeners[name] = fn; };
  const ctx = vm.createContext(sandbox);
  for (const file of ['meters.js', 'state.js']) {
    vm.runInContext(readFileSync(join(ROOT, 'ui/js', file), 'utf8'), ctx, { filename: file });
  }
  sandbox.window.__etcherHidden(true);
  sandbox.window.__etcherHidden(false);
  listeners.visibilitychange();
  eq('popup visibility changes skip meter streams and drawing', calls, []);
}

section('state.js sNum / lookKey');
try {
  const { x, sandbox } = load('ui/js/state.js', ['sNum', 'lookKey']);
  sandbox.S = null;
  eq('sNum before settings load uses the default', x.sNum('tempo_bpm', 120, 40, 240), 120);
  sandbox.S = { tempo_bpm: 129.6 };
  eq('sNum rounds', x.sNum('tempo_bpm', 120, 40, 240), 130);
  sandbox.S = { v: 999 };
  eq('sNum clamps high', x.sNum('v', 0, 0, 10), 10);
  sandbox.S = { v: -5 };
  eq('sNum clamps low', x.sNum('v', 5, 0, 10), 0);
  sandbox.S = { v: 'abc' };
  eq('sNum non-number uses the default', x.sNum('v', 7, 0, 10), 7);
  sandbox.S = { v: '42' };
  eq('sNum numeric string', x.sNum('v', 0, 0, 100), 42);
  eq('lookKey blanks the window part', x.lookKey({ a: 1, window: { x: 1 } }), '{"a":1,"window":null}');
} catch (e) { ok(`state.js loads and runs (${e.message})`, false); }

section('panels.js brTabOf');
try {
  const { x } = load('ui/js/panels.js', ['brTabOf']);
  eq('brTabOf("buttons") is the old name for midi', x.brTabOf('buttons'), 'midi');
  eq('brTabOf("midi")', x.brTabOf('midi'), 'midi');
  eq('brTabOf("plugins")', x.brTabOf('plugins'), 'plugins');
  eq('brTabOf(anything else)', x.brTabOf('presets'), 'plugins');
  eq('brTabOf("")', x.brTabOf(''), 'plugins');
} catch (e) { ok(`panels.js loads and runs (${e.message})`, false); }

section('init.js window polling');
for (const mode of ['main', 'popup', 'bubble']) {
  const sandbox = makeSandbox();
  const timers = new Map();
  const calls = [];
  Object.assign(sandbox, {
    POPUP: mode === 'popup', BUBBLE: mode === 'bubble', V: { hidden: false },
    SM: { tab: 'clip' }, sNum: (_key, fallback) => fallback,
    setTimeout: (step, ms) => timers.set(ms, step),
    api: () => new Promise(() => {}), h: () => ({}), tick() {}, pvInit() {},
    meterKick: () => calls.push('draw'), meterLine: () => calls.push('stream'),
    setsLoad: () => calls.push('sets'), clipMark: () => calls.push('clip'),
  });
  load('ui/js/init.js', [], '', sandbox);
  if (mode !== 'main') {
    eq(`${mode} skips mixer startup`, calls, []);
    eq(`${mode} skips Sets and Clip timers`, [...timers.keys()], mode === 'popup' ? [150] : []);
    continue;
  }
  eq('main starts meters and loads Sets', calls, ['draw', 'stream', 'sets']);
  const poll = () => { timers.get(3000)(); timers.get(800)(); };
  calls.length = 0;
  sandbox.V.hidden = true;
  poll();
  eq('native-hidden main skips Sets and Clip work', calls, []);
  sandbox.V.hidden = false;
  sandbox.document.hidden = true;
  poll();
  eq('document-hidden main skips Sets and Clip work', calls, []);
  sandbox.document.hidden = false;
  poll();
  eq('visible main resumes Sets and Clip work', calls, ['sets', 'clip']);
}

// ------------------------------------------------------------------ verdict
console.log(`js-smoke: ${pass} passed, ${fail} failed`);
if (fail) {
  console.log('failed checks:\n' + bad.map(b => `  - ${b}`).join('\n'));
  process.exit(1);
}
