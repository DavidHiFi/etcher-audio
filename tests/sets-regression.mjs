import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

const source = readFileSync(new URL('../ui/js/sets.js', import.meta.url), 'utf8');

async function replaceSet(action, { dirty, choice, statusFails = false, saveFails = false }) {
  const calls = [];
  const prompts = [];
  const file = { dataset: {}, classList: { toggle() {} } };
  const current = { name: 'Mix', path: 'Mix.etcher', dirty: false };
  const context = vm.createContext({
    $: selector => selector === '#mFile' || selector === '.sess' ? file : null,
    document: { addEventListener() {} },
    SHELL: false,
    S: { autosave: true },
    sessionWrites: new Set(), sessionFailures: 0, FX: { failures: 0 },
    sendSet: { flush: async () => true, busy: () => false },
    sendPathParam: { busy: () => false }, sendScPath: { busy: () => false },
    flushFx: () => undefined,
    post() {},
    h: (_tag, attrs) => attrs,
    dialog: (title, _body, buttons) => {
      prompts.push(title);
      buttons.find(button => button.label === choice).run();
    },
    async api(route) {
      calls.push(route);
      if (route === '/app/sets' && statusFails) throw new Error('Status unavailable');
      if (route === '/app/sets/save' && saveFails) throw new Error('Save failed');
      return { current: { ...current, dirty: route === '/app/sets' && dirty } };
    },
    async loadSession() {},
    async loadFx() {},
    toast() {},
    current,
  });

  vm.runInContext(source, context);
  vm.runInContext('setsTake({ current })', context);
  await vm.runInContext(action, context);
  return { calls, prompts };
}

const status = '/app/sets';
const prompt = 'Save changes first?';
assert.deepEqual(await replaceSet('setNew()', { dirty: true, choice: 'Cancel' }), {
  calls: [status], prompts: [prompt],
});
assert.deepEqual(await replaceSet('setOpen("Other.etcher")', { dirty: true, choice: 'Save' }), {
  calls: [status, '/app/sets/save', '/app/sets/open'], prompts: [prompt],
});
assert.deepEqual(await replaceSet('setOpen("Other.etcher")', { dirty: true, choice: 'Save', saveFails: true }), {
  calls: [status, '/app/sets/save'], prompts: [prompt],
});
assert.deepEqual(await replaceSet('setNew()', { dirty: true, choice: "Don't save" }), {
  calls: [status, '/app/sets/new'], prompts: [prompt],
});
assert.deepEqual(await replaceSet('setNew()', { dirty: false }), {
  calls: [status, '/app/sets/new'], prompts: [],
});
assert.deepEqual(await replaceSet('setNew()', { statusFails: true }), {
  calls: [status], prompts: [],
});
console.log('Set replacement checks passed');
