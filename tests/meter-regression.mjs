import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

let frames = 0;
let stripSets = 0;
const pending = [];
const sandbox = vm.createContext({
  window: {},
  document: { hidden: false },
  V: { hidden: false },
  BUBBLE: false,
  POPUP: false,
  EventSource: class { close() {} },
  Set: class extends Set {
    constructor() {
      super();
      stripSets++;
    }
  },
  requestAnimationFrame: () => ++frames,
  throttleBy: () => () => {},
  api: () => new Promise(resolve => pending.push(resolve)),
  tick: () => {},
});
for (const file of ['meters.js', 'session.js']) {
  vm.runInContext(readFileSync(new URL('../ui/js/' + file, import.meta.url), 'utf8'), sandbox);
}
const run = script => vm.runInContext(script, sandbox);
stripSets = 0; // Count allocations while handling readings, after module initialisation.
run('meterLine()');
const stream = run('MT.es');
const send = (sig, strips) => stream.onmessage({ data: JSON.stringify({ sig, strips, running: true }) });
const meters = value => Array.from({ length: 60 }, (_, id) => ['strip' + id, value, 0.2, 0, -1, 0]);
send('starting', meters(0.1));
const channels = run('MT.d.strip0.t');
for (let n = 1; n <= 300; n++) send('starting', meters(n / 300));
assert.equal(stripSets, 1);
assert.equal(run('MT.d.strip0.t'), channels);
assert.equal(channels[0], 1);
assert.equal(channels[1], 0.2);
assert.equal(frames, 1, 'readings coalesce before a scheduled frame');
send('removed', [['strip0', 0.5, 0.25, 0, -1, 0]]);
assert.equal(stripSets, 2);
assert.equal(run('Object.keys(MT.d).length'), 1);

stream.onerror();
run('MT.raf = 0');
const older = run('sessApi("/app/session")');
const newer = run('sessApi("/app/session")');
const reply = peak => ({ live: { strips: [{ id: 'strip0', peak: [peak, peak] }] } });
pending[1](reply(0.7));
await newer;
assert.equal(run('MT.fb.strip0.peak[0]'), 0.7);
assert.equal(frames, 2, 'fallback polls schedule a frame without a desk repaint');
pending[0](reply(0.2));
await older;
assert.equal(run('MT.fb.strip0.peak[0]'), 0.7, 'old polls cannot rewind the fallback reading');
send('removed', [['strip0', 0.8, 0.8, 0, -1, 0]]);
const livePoll = run('sessApi("/app/session")');
pending[2](reply(0.3));
await livePoll;
assert.equal(run('MT.d.strip0.t[0]'), 0.8);
run('MT.raf = 0');
stream.onerror();
assert.equal(run('MT.fb.strip0.peak[0]'), 0.3, 'disconnect uses the latest snapshot before the next poll');
assert.equal(frames, 3, 'disconnected meters redraw even if the next poll hangs');
run('V.hidden = true; meterLine(); V.hidden = false; meterLine()');
const currentStream = run('MT.es');
currentStream.onmessage({ data: JSON.stringify({ sig: 'new', strips: meters(0.9), running: true }) });
send('old', meters(0.1));
stream.onerror();
assert.equal(run('MT.live'), true, 'a replaced stream cannot disconnect its successor');
assert.equal(run('MT.d.strip0.t[0]'), 0.9);
console.log('Meter regression passed (60 strips, 300 live updates, removal, fallback, stale poll and replaced streams).');

const visibilityListeners = [];
const arrangementRequests = [];
const arrangementTimers = new Map();
const arrangementFrames = new Map();
let nextId = 0;
let paints = 0;
const arrangement = vm.createContext({
  window: { addEventListener() {} },
  document: { hidden: true, addEventListener: (event, fn) => {
    if (event === 'visibilitychange') visibilityListeners.push(fn);
  } },
  SM: { tab: 'session' },
  BUBBLE: true,
  lsGet: () => null,
  api: path => {
    assert.equal(path, '/app/arr/live');
    return new Promise(resolve => arrangementRequests.push(resolve));
  },
  performance: { now: () => 0 },
  meterLine() {},
  meterKick() {},
  $: () => ({ setAttribute() { paints++; }, classList: { toggle() {} } }),
  setTimeout: (fn, delay) => { arrangementTimers.set(++nextId, { fn, delay }); return nextId; },
  clearTimeout: id => arrangementTimers.delete(id),
  requestAnimationFrame: fn => { arrangementFrames.set(++nextId, fn); return nextId; },
  cancelAnimationFrame: id => arrangementFrames.delete(id),
});
for (const file of ['state.js', 'arrange.js']) {
  vm.runInContext(readFileSync(new URL('../ui/js/' + file, import.meta.url), 'utf8'), arrangement);
}
const arrange = script => vm.runInContext(script, arrangement);
const playing = { arr: { playing: true } };
arrange('SM.tab = "arr"; arrPoll()');
assert.equal(arrangementRequests.length, 0, 'starting hidden leaves the playhead paused');
arrangement.document.hidden = false;
for (const listener of visibilityListeners) listener();
assert.equal(arrangementRequests.length, 1, 'first show resumes a hidden start');
arrange('window.__etcherHidden(true); arrPoll()');
assert.equal(arrangementRequests.length, 1, 'native hide blocks new requests');
arrange('window.__etcherHidden(false); window.__etcherHidden(false); arrPoll()');
assert.equal(arrangementRequests.length, 1, 'resume coalesces with a pending poll');
arrangementRequests[0](playing);
await new Promise(resolve => setImmediate(resolve));
assert.equal(paints, 0, 'a response from before the hide cannot paint after resume');
assert.equal(arrangementFrames.size, 0);
assert.equal(arrangementTimers.size, 1);
const [resumeTimer] = arrangementTimers.values();
assert.equal(resumeTimer.delay, 0);
const resumePoll = resumeTimer.fn();
arrangementRequests[1](playing);
await resumePoll;
assert.equal(arrangementFrames.size, 1);
assert.equal(arrangementTimers.size, 1);
arrangement.document.hidden = true;
for (const listener of visibilityListeners) listener();
assert.equal(arrangementFrames.size, 0, 'browser hide cancels the playhead frame');
assert.equal(arrangementTimers.size, 0, 'browser hide cancels the poll timer');
arrangement.document.hidden = false;
for (const listener of visibilityListeners) listener();
arrange('window.__etcherHidden(false)');
assert.equal(arrangementRequests.length, 3, 'browser and native resume start one request');
console.log('Arrangement regression passed (native and browser visibility, stale response, single resume).');
