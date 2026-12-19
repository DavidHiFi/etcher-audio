'use strict';
// The log pop-over.
/* ================================================================ log */
const LG ={ after: 0, entries: [], filter: 'all' };
(function bindF() { seg($('#lgFilter'), LG.filter, f => { LG.filter = f; bindF(); paintLog(true); }); })();
async function loadLog() {
  let j; try { j = await api('/app/log?after=' + LG.after); } catch (e) { return; }
  if (j.entries.length) { LG.entries.push(...j.entries); LG.after = j.entries[j.entries.length - 1].id; LG.entries = LG.entries.slice(-600); paintLog(); }
  else if (!LG.entries.length) paintLog(true);
}
function paintLog(full) {
  const box = $('#lgList');
  const atEnd = box.scrollHeight - box.scrollTop - box.clientHeight < 40;
  const keep = e => LG.filter === 'all' || (LG.filter === 'warn' ? e.level !== 'info' : e.level === 'error');
  const row = e => h('div', { class: 'le ' + e.level }, h('span', { class: 'dim num', text: clock(e.ms) }), h('span', { class: 'a', text: e.area }), h('span', { class: 'm', text: e.msg }));
  const list = LG.entries.filter(keep);
  // Append only the new rows when the list merely grew; a filter change or a
  // clear (full) rebuilds, as before.
  if (!full && LG._lastId && list.length && list.some(e => e.id === LG._lastId)) {
    for (const e of list) if (e.id > LG._lastId) box.append(row(e));
    while (box.children.length > 600) box.firstChild.remove();
    LG._lastId = list[list.length - 1].id;
    if (atEnd) box.scrollTop = box.scrollHeight;
    return;
  }
  box.innerHTML = '';
  LG._lastId = list.length ? list[list.length - 1].id : 0;
  if (!list.length) { box.append(empty('info', 'Nothing here yet', LG.filter === 'all' ? 'Events show up as they happen.' : 'No warnings or errors. All good.')); return; }
  for (const e of list) box.append(row(e));
  if (atEnd || full) box.scrollTop = box.scrollHeight;
}
$('#lgCopy').onclick = async () => {
  const text = LG.entries.map(e => `${clock(e.ms)}  ${e.level.padEnd(5)}  ${e.area.padEnd(8)}  ${e.msg}`).join('\n');
  try { await navigator.clipboard.writeText(text); toast('Log copied.', 'ok'); } catch (e) { toast("Can't copy the log.", 'bad'); }
};
$('#lgClear').onclick = async () => { try { await api('/app/log/clear', {}); LG.entries = []; paintLog(true); } catch (e) { toast(e.message, 'bad'); } };
