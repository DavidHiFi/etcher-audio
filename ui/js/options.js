'use strict';
// Input and output pick lists for each strip.
/* ---- option lists */
// A track on Etcher's sound card picks one named input in Audio From, so the
// value carries the channels too: 'device:asio:...#3/4'.
const inputText = c => c.length === 2 && c[0] === 1 ? '' : chText(c);
const fromValue = t => {
  if (!t.from) return '';
  if (t.from.process != null) return 'process:' + t.from.process;
  if (isAsio(t.from.device) && (!matrixAsio(t.from.device) || PATHS || SM.asioDevice)) return 'device:' + t.from.device + '#' + chText(chansOf(t.input) || [1, 2]);
  return 'device:' + t.from.device;
};
function fromSpec(v) {
  if (!v) return null;
  if (v.startsWith('process:')) return { process: v.slice(8) };
  if (v.startsWith('device:')) return { device: v.slice(7).replace(/#[\d/]+$/, '') };
  return { process: v };
}
// What a pick in Audio From sends: the source, plus its channels when it names them.
function fromPick(v) {
  const m = /#([\d/]+)$/.exec(v || '');
  if (m) return { from: fromSpec(v), input: inputText(m[1].split('/').map(Number)) };
  return v?.startsWith('device:etcher:') ? { from: fromSpec(v), input: '' } : { from: fromSpec(v) };
}
// A VB cable already listed by its path on Etcher's sound card stays out of the
// device lists, so nothing shows twice.
const viaCard = n => {
  if (!PATHS || !VB_TAIL.test(n || '')) return false;
  const c = n.replace(VB_TAIL, '');
  return PATHS.inputs.some(x => x.name === c) || PATHS.outputs.some(x => x.name === c);
};
// A real speaker or output that a pair on Etcher's sound card already plays into.
const byCard = n => !!PATHS && PATHS.outputs.some(x => x.name === n);
const cableFor = (flow, dev) => SM.cables.find(c => c.flow === flow && c.bound === dev);
// A cable on a VB endpoint goes by the name Windows gives it; any other keeps Etcher's own.
const cableLabel = c => VB_TAIL.test(c.bound) ? splitName(c.bound)[0] : c.name;
const matrixAsio = n => /^asio:VB-Matrix /i.test(n || '');
const asioLabel = n => n.replace(/^asio:/i, '');
function ownLabel(value) {
  const key = value.replace(/^device:/, '').match(/^etcher:(.+)$/)?.[1];
  if (!key) return '';
  const assigned = SM.vdev?.assigned || {};
  return Object.hasOwn(assigned, key) ? assigned[key].name : 'Etcher device';
}
function ownDevice(id, side) {
  const assigned = SM.vdev?.assigned || {};
  const key = `${id}:${side}`;
  if (Object.hasOwn(assigned, key)) return { key, assignment: assigned[key], side };
  const a = Object.hasOwn(assigned, id) && assigned[id];
  return a && a.kind === (side === 'from' ? 'output' : 'input') ? { key: id, assignment: a } : null;
}
function ownOptions(id, side, prefix) {
  if (!SM.vdev?.driver) return [];
  const group = 'Etcher devices';
  const a = ownDevice(id, side);
  if (!a) return [{ value: '@etcher-create', label: 'Create Etcher Device…', group }];
  return [
    { value: prefix + 'etcher:' + a.key, label: a.assignment.name, group },
    { value: '@etcher-rename', label: 'Edit Name and Icon…', group },
    { value: '@etcher-remove', label: 'Remove Etcher Device…', group },
  ];
}
