import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { setImmediate } from 'node:timers/promises';
import vm from 'node:vm';

const source = readFileSync(new URL('../ui/js/plugins.js', import.meta.url), 'utf8');
const A = { t: 'vst3', name: 'A', add: { kind: 'plugin', name: 'A' } };
const B = { t: 'fx', name: 'B', add: { kind: 'delay', name: 'B' } };
const SET = '/app/preview/set', CLEAR = '/app/preview/clear';

function previewHarness() {
  const pending = [], calls = [], notices = [], added = [], opens = [];
  const toggle = { setAttribute() {} };
  const bar = { hidden: true, append() {} };
  const element = { addEventListener() {} };
  const sandbox = vm.createContext({
    $: sel => sel === '#pvOn' ? toggle : sel === '#pvBar' ? bar : element,
    h: () => ({}),
    BR: { open: false },
    added, effAt: () => ({ id: 'clicked' }),
    SM: { sel: 'track', data: { running: true, session: { tracks: [{ id: 'track' }], returns: [] } } },
    S: { cue_device: 'cue' },
    lsGet: name => name === 'etcher.preview.on' ? '1' : null,
    lsSet() {},
    toast: (message, kind) => notices.push([message, kind]),
    api(path, body) {
      calls.push(path);
      if (path === '/app/plugins/open') opens.push(body);
      if (path !== SET && path !== CLEAR) return Promise.resolve();
      return new Promise((resolve, reject) => pending.push({ path, body, resolve, reject }));
    },
  });
  vm.runInContext(source, sandbox);
  const app = vm.runInContext('addFx = it => added.push(it.name); initPv(); ({ pick: plPick, stop: pvStop, keep: pvKeep, open: plOpen, now: () => PLV.now?.it.name })', sandbox);
  let playing = 'left from reload';
  return {
    ...app, calls, notices, bar, added, opens,
    toggle: () => toggle.onclick(),
    playing: () => playing,
    requests: () => pending.map(req => req.path),
    async reply(path, error) {
      const req = pending.shift();
      assert.equal(req?.path, path);
      if (error) req.reject(new Error(error));
      else {
        playing = path === SET ? req.body.effect.name : null;
        req.resolve({ ok: true });
      }
      await setImmediate();
    },
  };
}

{
  const p = previewHarness();
  await p.reply(CLEAR);
  const start = p.pick(A);
  p.toggle();
  assert.deepEqual(p.requests(), [SET], 'Stop waits for the first set request');
  await p.reply(SET);
  await start;
  assert.deepEqual(p.requests(), [CLEAR], 'turning Preview off still clears a pending start');
  await p.reply(CLEAR);
  assert.equal(p.playing(), null);
  assert.equal(p.now(), undefined);
  assert.equal(p.bar.hidden, true);
  assert.deepEqual(p.calls, [CLEAR, SET, CLEAR], 'a cancelled plug-in preview never opens a window');
}

{
  const p = previewHarness();
  const first = p.pick(A);
  assert.deepEqual(p.requests(), [CLEAR], 'startup clear runs before the first set');
  await p.reply(CLEAR);
  p.toggle();
  p.toggle();
  const second = p.pick(B);
  assert.deepEqual(p.requests(), [SET], 'B waits for A and the stop between them');
  await p.reply(SET);
  await first;
  assert.equal(p.bar.hidden, true);
  await p.reply(CLEAR);
  await p.reply(SET);
  await second;
  assert.equal(p.playing(), 'B');
  assert.equal(p.now(), 'B');
  assert.equal(p.bar.hidden, false);
  assert.deepEqual(p.calls, [CLEAR, SET, CLEAR, SET]);
}

{
  const p = previewHarness();
  await p.reply(CLEAR);
  const first = p.pick(A);
  const second = p.pick(B);
  await p.reply(SET, 'A failed');
  await first;
  await p.reply(SET);
  await second;
  assert.equal(p.playing(), 'B', 'a rejected request does not block its queued replacement');
  assert.equal(p.now(), 'B');
  assert.deepEqual(p.notices, [], 'errors from superseded previews do not interrupt the latest one');
}

{
  const p = previewHarness();
  await p.reply(CLEAR);
  const first = p.pick(A);
  const second = p.pick(B);
  assert.deepEqual(p.requests(), [SET]);
  await p.reply(SET);
  await first;
  await p.reply(SET, 'B failed');
  await second;
  assert.deepEqual(p.notices, [['B failed', 'info']]);
  assert.equal(p.playing(), 'A');
  assert.equal(p.now(), 'A', 'the earlier preview stays visible when its replacement fails');
  const switching = p.pick(B);
  await p.keep();
  assert.deepEqual(p.added, [], 'Keep cannot apply the wrong settings during a switch');
  await p.reply(SET, 'Switch failed');
  await switching;
  const stop = p.stop();
  await p.reply(CLEAR, 'Stop failed');
  await stop;
  assert.deepEqual(p.notices, [['B failed', 'info'], ['Switch failed', 'info'], ['Stop failed', 'bad']]);
  assert.equal(p.now(), 'A', 'Stop remains available for retry');
  const retry = p.stop();
  await p.reply(CLEAR);
  await retry;
  await p.stop();
  assert.equal(p.playing(), null);
  assert.equal(p.bar.hidden, true);
  assert.deepEqual(p.requests(), [], 'a second stop when idle leaves no extra requests');
}

{
  const p = previewHarness();
  await p.reply(CLEAR);
  const start = p.pick(B);
  await p.reply(SET);
  await start;
  const keep = p.keep();
  await p.reply(CLEAR, 'Stop failed');
  await keep;
  assert.deepEqual(p.added, [], 'a failed stop must not double the effect by adding it too');
  assert.equal(p.now(), 'B');
  const retry = p.keep();
  await p.reply(CLEAR);
  await retry;
  assert.deepEqual(p.added, ['B']);
  await p.open('Voice', [1]);
  assert.equal(p.opens[0].id, 'clicked');
}

console.log('Preview regression passed (pending stop, replacement ordering, errors, retry and Keep).');
