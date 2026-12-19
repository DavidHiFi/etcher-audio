// Settings panel for every Etcher key. One table below says which boxes each
// action shows. The lists (tracks, effects, devices) come live from Etcher
// through the plugin; nothing here talks to Etcher directly.
(function () {
  "use strict";

  var GLYPHS = ["etcher", "mixer", "track", "mute", "unmuted", "solo", "power", "volume-up", "volume-down", "pan", "send", "effect", "setting", "mic", "mic-off", "bypass", "record", "add-track", "back", "next", "prev", "clip", "censor", "looper", "loop-record", "overdub", "play", "stop", "undo", "clear", "speed-up", "speed-down", "reverse", "tape-stop", "app-volume", "headphones", "speakers", "window", "folder", "pitch-up", "pitch-down", "beat-repeat", "widener", "eq", "reverb", "pitch", "bitcrush", "radio", "phone", "laser", "sfx", "soundboard", "fx", "arm", "scene", "stop-all", "redo", "delay"];
  var PREFIX = "com.davidhifi.etcher.";

  function sel(options) { return { type: "select", options: options }; }
  function mode(options, def) { return { key: "mode", label: "Key action", type: "select", options: options, def: def }; }

  var NAME = { key: "name", label: "Label on the key", type: "text", hint: "Leave blank for the default label." };
  var GLYPH = { key: "glyph", label: "Icon", type: "glyph" };
  var FACE = { key: "face", label: "Artwork", type: "select", options: [["", "Etcher draws it"], ["own", "Keep my own picture"]], hint: "Custom artwork uses your on and off pictures." };
  var TRACK = { key: "track", label: "Track or return", type: "track" };
  var TRACK_ONLY = { key: "track", label: "Track", type: "tracks" };
  var SWITCH = mode([["toggle", "Switch on and off"], ["on", "Switch on"], ["off", "Switch off"]], "toggle");
  var CHAIN = { key: "chain", label: "Effect chain", type: "chain" };
  var EFFECT = { key: "effect", label: "Effect", type: "effect" };
  var STEP_DB = { key: "step", label: "Step (dB)", type: "number", def: 1 };

  var SCHEMA = {
    mute: [TRACK, NAME, GLYPH, FACE],
    solo: [TRACK, NAME, GLYPH, FACE],
    trackon: [TRACK, NAME, GLYPH, FACE],
    volume: [TRACK,
      mode([["set", "Set to a level"], ["up", "Turn up"], ["down", "Turn down"]], "set"),
      { key: "db", label: "Level (dB)", type: "number", def: 0, when: { mode: ["set"] }, hint: "-60 to +6. Holding the key for half a second resets to 0 dB." },
      Object.assign({ when: { mode: ["up", "down"] }, hint: "Hold the key to keep stepping." }, STEP_DB),
      NAME, GLYPH],
    pan: [TRACK,
      mode([["set", "Set to a spot"], ["left", "Nudge left"], ["right", "Nudge right"], ["centre", "Centre"]], "set"),
      { key: "value", label: "Pan (-50 left to 50 right)", type: "number", def: 0, when: { mode: ["set"] } },
      { key: "step", label: "Step", type: "number", def: 5, when: { mode: ["left", "right"] } },
      NAME, GLYPH],
    send: [TRACK, { key: "ret", label: "Send to", type: "ret" },
      mode([["toggle", "Switch on and off"], ["set", "Set to a level"], ["up", "Turn up"], ["down", "Turn down"]], "toggle"),
      { key: "level", label: "Level (dB)", type: "number", def: 0, when: { mode: ["set"] } },
      Object.assign({ when: { mode: ["up", "down"] } }, STEP_DB),
      NAME, GLYPH],
    clip: [TRACK_ONLY, { key: "slot", label: "Clip slot", type: "number", def: 1, hint: "1 is the top slot. The key lights while this clip plays." }, NAME, GLYPH, FACE],
    scene: [{ key: "row", label: "Scene row", type: "number", def: 1, hint: "1 is the top row. Every track plays its clip in that row; a track with no clip there stops." }, NAME, GLYPH, FACE],
    stopall: [{ key: "track", label: "Stop", type: "tracks", empty: "Every clip" }, NAME, GLYPH, FACE],
    arm: [TRACK, SWITCH, NAME, GLYPH, FACE],
    monitor: [TRACK_ONLY, SWITCH, NAME, GLYPH, FACE],
    trackdelay: [TRACK,
      mode([["set", "Set to a delay"], ["toggle", "Switch the delay on and off"], ["up", "Add"], ["down", "Take away"]], "set"),
      { key: "ms", label: "Delay (ms)", type: "number", def: 10, when: { mode: ["set", "toggle"] }, hint: "0 to 1000. 0 means no delay." },
      { key: "step", label: "Step (ms)", type: "number", def: 1, when: { mode: ["up", "down"] }, hint: "Hold the key to keep stepping." },
      NAME, GLYPH, FACE],
    undo: [NAME, GLYPH],
    redo: [NAME, GLYPH],
    effect: [CHAIN, EFFECT,
      { key: "also", label: "Also switch", type: "multi", hint: "Tick more effects to switch them together as a group." },
      mode([["toggle", "Switch on and off"], ["on", "Switch on"], ["off", "Switch off"], ["hold", "On while held"]], "toggle"),
      NAME, GLYPH, FACE],
    setting: [CHAIN, EFFECT, { key: "param", label: "Setting", type: "param" },
      mode([["set", "Set or toggle on press"], ["hold", "Act while held"]], "set"),
      { key: "value", label: "Value", type: "text", hint: "Use a number or toggle. Built-in effects also accept steps like +12 or -3. Hold sends 1 while held by default and 0 on release." },
      NAME, GLYPH, FACE],
    voicemute: [mode([["toggle", "Switch on and off"], ["on", "Switch on"], ["off", "Switch off"]], "toggle"), NAME, GLYPH, FACE],
    bypass: [mode([["toggle", "Switch on and off"], ["on", "Switch on"], ["off", "Switch off"]], "toggle"), NAME, GLYPH, FACE],
    record: [mode([["toggle", "Start and stop"], ["on", "Start"], ["off", "Stop"]], "toggle"), NAME, GLYPH],
    addtrack: [
      { key: "kind", label: "Add a", type: "select", options: [["track", "Track"], ["return", "Return"]], def: "track" },
      { key: "name", label: "Name of the new one", type: "text", hint: "Also the label on the key." },
      { key: "source", label: "Input", type: "source" }, GLYPH],
    appvolume: [{ key: "device", label: "Device", type: "device" }, { key: "app", label: "App", type: "app" },
      mode([["up", "Turn up"], ["down", "Turn down"], ["set", "Set to a level"], ["mute", "Mute"]], "up"),
      { key: "step", label: "Step (%)", type: "number", def: 5, when: { mode: ["up", "down"] } },
      { key: "value", label: "Level (%)", type: "number", def: 50, when: { mode: ["set"] } },
      NAME, GLYPH],
    devicevolume: [{ key: "device", label: "Device", type: "device" },
      mode([["up", "Turn up"], ["down", "Turn down"], ["set", "Set to a level"], ["mute", "Mute"]], "up"),
      { key: "step", label: "Step (%)", type: "number", def: 5, when: { mode: ["up", "down"] } },
      { key: "value", label: "Level (%)", type: "number", def: 50, when: { mode: ["set"] } },
      NAME, GLYPH],
    mixer: [NAME, GLYPH],
    window: [NAME, GLYPH]
  };

  var form = document.getElementById("form");
  var statusEl = document.getElementById("status");
  var ws = null, uuid = "", action = "", S = {}, L = { up: false, tracks: [], returns: [], chains: [], mixer: [], inputs: [], apps: [] };

  function send(o) { if (ws && ws.readyState === 1) ws.send(JSON.stringify(o)); }
  function save() { send({ event: "setSettings", context: uuid, payload: S }); }
  function ask() { send({ event: "sendToPlugin", action: PREFIX + action, context: uuid, payload: { event: "lists" } }); }

  function el(tag, cls, text) {
    var e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text != null) e.textContent = text;
    return e;
  }

  function setVal(key, v) {
    if (v === "" || v == null || (typeof v === "number" && isNaN(v))) delete S[key]; else S[key] = v;
    save();
  }

  function visible(f) {
    if (!f.when) return true;
    for (var k in f.when) {
      var cur = S[k];
      if (cur == null || cur === "") {
        var def = null;
        (SCHEMA[action] || []).forEach(function (x) { if (x.key === k) def = x.def; });
        cur = def;
      }
      if (f.when[k].indexOf(cur) < 0) return false;
    }
    return true;
  }

  // Build a select from [value, label] pairs. A saved value Etcher no longer lists stays selectable.
  function makeSelect(pairs, key, empty, onchange, def) {
    var s = document.createElement("select");
    var cur = S[key] == null || S[key] === "" ? (def == null ? "" : String(def)) : String(S[key]);
    var has = false;
    if (empty != null) s.appendChild(new Option(empty, ""));
    pairs.forEach(function (p) {
      if (p.group) { var g = document.createElement("optgroup"); g.label = p.group; s.appendChild(g); return; }
      var parent = s.lastChild && s.lastChild.tagName === "OPTGROUP" && p.inGroup ? s.lastChild : s;
      parent.appendChild(new Option(p[1], p[0]));
      if (String(p[0]) === cur) has = true;
    });
    if (cur !== "" && !has) s.appendChild(new Option(cur + " (not found)", cur));
    s.value = cur;
    s.addEventListener("change", function () { onchange(s.value); });
    return s;
  }

  function trackPairs(withTracks, withReturns) {
    var out = [];
    if (withTracks && L.tracks.length) {
      out.push({ group: "Tracks" });
      L.tracks.forEach(function (t) { var p = [t.id, t.name || t.id]; p.inGroup = true; out.push(p); });
    }
    if (withReturns && L.returns.length) {
      out.push({ group: "Returns" });
      L.returns.forEach(function (t) { var p = [t.id, t.name || t.id]; p.inGroup = true; out.push(p); });
    }
    return out;
  }

  function chainObj() {
    for (var i = 0; i < L.chains.length; i++) if (L.chains[i].name === S.chain) return L.chains[i];
    return null;
  }
  function effectObj() {
    var c = chainObj();
    if (!c) return null;
    for (var i = 0; i < c.effects.length; i++) if (c.effects[i].ref === S.effect) return c.effects[i];
    return null;
  }
  function indent(e) { return new Array((e.depth || 0) + 1).join("    ") + e.title; }

  function control(f) {
    var c, v;
    switch (f.type) {
      case "text":
        c = el("input"); c.type = "text"; c.value = S[f.key] == null ? "" : S[f.key];
        c.addEventListener("input", function () { setVal(f.key, c.value); });
        return c;
      case "number":
        c = el("input"); c.type = "number"; c.step = "any";
        v = S[f.key]; c.value = v == null || v === "" ? "" : v; if (f.def != null) c.placeholder = String(f.def);
        c.addEventListener("input", function () { setVal(f.key, c.value === "" ? "" : parseFloat(c.value)); });
        return c;
      case "select":
        return makeSelect(f.options.map(function (o) { return Array.isArray(o) ? o : [o, o]; }), f.key,
          null, function (x) { setVal(f.key, x); render(); }, f.def != null ? f.def : (f.options[0] && f.options[0][0]));
      case "glyph":
        return makeSelect(GLYPHS.map(function (g) { return [g, g]; }), f.key, "Etcher's own", function (x) { setVal(f.key, x); });
      case "track":
        return makeSelect(trackPairs(true, true), f.key, "Pick one", function (x) { setVal(f.key, x); });
      case "tracks":
        return makeSelect(trackPairs(true, false), f.key, f.empty || "Pick one", function (x) { setVal(f.key, x); });
      case "ret":
        return makeSelect(trackPairs(false, true), f.key, "Pick one", function (x) { setVal(f.key, x); });
      case "chain":
        return makeSelect(L.chains.map(function (x) { return [x.name, x.name]; }), f.key, "Pick one", function (x) { setVal(f.key, x); delete S.effect; delete S.param; delete S.also; save(); render(); });
      case "effect":
        return makeSelect((chainObj() ? chainObj().effects : []).map(function (e) { return [e.ref, indent(e)]; }), f.key, "Pick one", function (x) { setVal(f.key, x); delete S.param; save(); render(); });
      case "param":
        var effect = effectObj();
        var params = ((effect || {}).params || []).map(function (p) { return [p.id, p.label || p.id]; });
        var chooseParam = function (x) {
          if (effect && effect.tapeStop && /^play$/i.test(x) && !S.mode && !S.value) S.mode = "hold";
          setVal(f.key, x);
          render();
        };
        if (!effect || effect.kind !== "plugin") return makeSelect(params, f.key, "Pick one", chooseParam);
        var manual = el("input");
        manual.type = "text";
        manual.placeholder = "Plug-in setting name";
        manual.setAttribute("aria-label", manual.placeholder);
        manual.addEventListener("change", function () { chooseParam(manual.value.trim()); });
        if (!params.length) { manual.value = S.param || ""; return manual; }
        if (S.param && !params.some(function (p) { return p[0] === S.param; })) params.push([S.param, S.param]);
        params.push(["__other__", "Other setting…"]);
        var picker = makeSelect(params, f.key, "Pick one", function (x) {
          if (x !== "__other__") return chooseParam(x);
          manual.hidden = false;
          manual.focus();
        });
        c = el("div", "params");
        manual.hidden = true;
        c.appendChild(picker);
        c.appendChild(manual);
        return c;
      case "device":
        return makeSelect(L.mixer.map(function (d) { return [d.id, d.name || d.id]; }), f.key, "Pick one", function (x) {
          setVal(f.key, x);
          var d = L.mixer.filter(function (m) { return m.id === x; })[0];
          if (d) { S.deviceName = d.name; save(); }
          if (action === "appvolume") { delete S.app; delete S.appName; save(); }
          render();
        });
      case "app":
        var dev = L.mixer.filter(function (m) { return m.id === S.device; })[0];
        return makeSelect(((dev && dev.apps) || []).map(function (a) { return [a.key, a.name || a.key]; }), f.key, "Pick one", function (x) {
          setVal(f.key, x);
          var a = ((dev && dev.apps) || []).filter(function (p) { return p.key === x; })[0];
          if (a) { S.appName = a.name; save(); }
        });
      case "source":
        var pairs = L.inputs.map(function (d) { return ["device:" + d.id, d.name || d.id]; })
          .concat(L.apps.map(function (a) { return ["app:" + a.exe, (a.name || a.exe) + " (app)"]; }));
        return makeSelect(pairs, f.key, "Nothing", function (x) { setVal(f.key, x); });
      case "multi":
        c = el("div", "checks");
        var list = (chainObj() ? chainObj().effects : []).filter(function (e) { return e.ref !== S.effect; });
        if (!list.length) c.appendChild(el("div", null, "Pick a chain first."));
        list.forEach(function (e) {
          var l = el("label"), cb = el("input"); cb.type = "checkbox";
          cb.checked = (S.also || []).indexOf(e.ref) >= 0;
          cb.addEventListener("change", function () {
            var cur = (S.also || []).filter(function (x) { return x !== e.ref; });
            if (cb.checked) cur.push(e.ref);
            if (cur.length) S.also = cur; else delete S.also;
            save();
          });
          l.appendChild(cb); l.appendChild(el("span", null, indent(e)));
          c.appendChild(l);
        });
        return c;
    }
    return el("span");
  }

  function render() {
    form.textContent = "";
    var fields = SCHEMA[action];
    if (!fields) {
      form.appendChild(el("div", "row", "This key is part of the Etcher mixer pages and has no settings."));
    } else {
      fields.forEach(function (f) {
        if (!visible(f)) return;
        var effect = effectObj();
        var tape = action === "setting" && effect && effect.tapeStop && /^play$/i.test(S.param || "") &&
          (S.mode === "hold" || S.value == null || /^(toggle|0|1|)$/.test(S.value));
        if (tape && f.key === "value") return;
        var row = el("div", "row");
        row.appendChild(el("label", null, f.label));
        var box = el("div", "ctl");
        if (tape && f.key === "mode") {
          var current = S.mode === "hold" ? "hold" : String(S.value == null ? "" : S.value) || "toggle";
          var choice = makeSelect([["toggle", "Toggle Play"], ["hold", "Stop while held"], ["1", "Play"], ["0", "Stop"]],
            "tapeAction", null, function (x) {
              S.mode = x === "hold" ? "hold" : "set";
              if (x === "hold") delete S.value; else S.value = x;
              save();
              render();
            }, current);
          box.appendChild(choice);
        } else {
          box.appendChild(control(f));
        }
        var input = box.querySelector("input,select");
        if (input) {
          input.id = "field-" + f.key;
          row.firstChild.htmlFor = input.id;
        }
        row.appendChild(box);
        if (f.hint) row.appendChild(el("div", "hint", f.hint));
        form.appendChild(row);
      });
    }
    if (!L.up) {
      statusEl.hidden = false; statusEl.className = "status";
      statusEl.textContent = "Etcher is off. Lists fill in when it is running.";
    } else {
      statusEl.hidden = true;
    }
  }

  function onMessage(e) {
    var m; try { m = JSON.parse(e.data); } catch (x) { return; }
    if (m.event === "didReceiveSettings") {
      S = (m.payload && m.payload.settings) || {};
      render();
    } else if (m.event === "sendToPropertyInspector" && m.payload && m.payload.event === "lists") {
      L = m.payload.lists || L;
      render();
    }
  }

  document.getElementById("refresh").addEventListener("click", ask);

  window.connectElgatoStreamDeckSocket = function (port, inUUID, registerEvent, info, actionInfo) {
    uuid = inUUID;
    var ai = {}; try { ai = JSON.parse(actionInfo); } catch (x) { /* keep empty */ }
    action = String(ai.action || "").replace(PREFIX, "");
    S = (ai.payload && ai.payload.settings) || {};
    render();
    ws = new WebSocket("ws://127.0.0.1:" + port);
    ws.onopen = function () {
      send({ event: registerEvent, uuid: inUUID });
      send({ event: "getSettings", context: inUUID });
      ask();
    };
    ws.onmessage = onMessage;
  };

  // Opened in a normal browser for a look: pretend to be a volume key.
  if (!/QtWebEngine|Elgato/i.test(navigator.userAgent) && location.search.indexOf("demo") >= 0) {
    action = location.search.replace(/.*demo=?/, "") || "volume";
    render();
  }
})();
