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
  EventSource: class {},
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
assert.equal(run('MT.fb.strip0.peak[0]'), 0.7);
console.log('Meter regression passed (60 strips, 300 live updates, removal, fallback, stale poll and reconnect).');
