# Etcher Stream Deck: key settings

This is the exact list of settings each action reads. A profile migration writes
these into the key's `Settings` object. Anything not listed is ignored.

Every action UUID is `com.davidhifi.etcher.<id>`. The plugin UUID is
`com.davidhifi.etcher`.

## Rules for every action

- `name` (text, optional) is the label on the key. It replaces the label the plugin would
  draw. Works on every action except the mixer page keys (mslot, tktile, tksend, tkminus,
  tkplus, tkprev, tknext, mprev, mnext). Clear Stream Deck's own Title on a migrated key
  and put the old title here.
- `glyph` (text, optional) is the picture on the key. Must be a name from the glyph list
  at the bottom. An unknown name is ignored.
- `track` takes a track id or name, or a return id or name (so a key can mute, solo or set
  the level of `b-hd650` or `e-speakers`). Matching is case-insensitive, tracks before
  returns, id before name. `tlm`, `TLM`, `b-hd650`, `desktop` and `e-speakers` all work if
  those ids exist in Etcher. `ret` (a send's return) takes a return id or name the same way.
  Sends only exist on tracks, so a `send` key needs a real track.
- `face` (text, optional) set to `"own"` means the key keeps its own picture. The plugin
  then never calls setImage or setTitle for it. It only calls `setState`, and only when the
  state changes. Works on `trackon`, `mute`, `solo`, `arm`, `monitor`, `trackdelay`,
  `clip`, `scene`, `stopall`, `effect`, `setting`, `voicemute` and `bypass`, which each
  have two states in the manifest. Without `face: "own"` the plugin
  draws the face itself, as before. State 0 and 1 mean:

  | Action | State 0 | State 1 |
  |---|---|---|
  | trackon, mute | playing (not muted) | muted |
  | solo | soloed | not soloed |
  | arm | armed | not armed |
  | monitor | monitoring (In) | monitor off |
  | trackdelay | has a delay | no delay (0 ms) |
  | clip | this slot is playing | not playing |
  | scene | a clip in this row is playing | nothing in the row plays |
  | stopall | something it would stop is playing | nothing playing |
  | effect | on (any listed effect on) | off |
  | setting | switch is on, or a number setting | switch is off |
  | voicemute | mic live | mic muted |
  | bypass | chain working | chain bypassed |

  While Etcher is off, or the key's target is missing, the state is left as it was.
```json
{"track": "a-game", "face": "own"}
```
- Numbers may be sent as numbers or as numeric text.
- Settings missing or empty: the key shows what is missing and a press flashes the alert.
- Keys never call Etcher while it is off. They dim, say "Etcher off" and alert on press.
  The Back and Mixer keys still work.

## Track keys

### mute, solo, trackon
`track`: required, a track or a return. `mute` and `trackon` toggle mute; `solo` toggles
solo. Shows live state.
```json
{"track": "tlm", "name": "Mic"}
```
```json
{"track": "b-hd650", "name": "HD 650"}
```

### volume
- `track`: required.
- `mode`: `set` (default), `up`, `down`.
- `db`: for `set`, the level in dB, -60 to +6. Default 0.
- `step`: for `up` and `down`, dB per press. Default 1.
- Up and down keys repeat while held (400 ms, then every 150 ms). Set keys reset to 0 dB
  on a long press (over 500 ms).
```json
{"track": "desktop", "mode": "down", "step": 2}
```

### pan
- `track`: required.
- `mode`: `set` (default), `left`, `right`, `centre`.
- `value`: for `set`, -50 (left) to 50 (right) on the Ableton scale. Default 0.
- `step`: for `left` and `right`, units per press. Default 5.
- Left and right repeat while held. A long press centres the pan (set and centre keys).
```json
{"track": "b-hd650", "mode": "left", "step": 5}
```

### send
- `track`, `ret`: both required.
- `mode`: `toggle` (default), `set`, `up`, `down`.
- `level`: for `set`, dB. Default 0.
- `step`: for `up` and `down`, dB per press. Default 1.
- Up and down repeat while held. On `toggle` and `set` keys a long press (over 500 ms)
  sets the send to its default: 0 dB and on.
```json
{"track": "tlm", "ret": "reverb", "mode": "toggle"}
```

### arm
- `track`: required, a track or a return.
- `mode`: `toggle` (default), `on`, `off`.
- Posts `/app/session/set {track, arm}` with `"toggle"`, `true` or `false`, the same body
  the app's own arm button sends. Lit red with "Armed" while the track is armed.
```json
{"track": "tlm", "mode": "toggle"}
```

### monitor
- `track`: required, a track (returns have no monitor; the key says so).
- `mode`: `toggle` (default), `on`, `off`.
- Posts `/app/session/set {track, monitor}`. Shows "In" and a green dot while the track
  hears its input, "Off" when it does not. Etcher leaves monitoring on by default.
```json
{"track": "guitar", "mode": "toggle"}
```

### trackdelay
- `track`: required, a track or a return.
- `mode`: `set` (default), `toggle`, `up`, `down`.
- `ms`: for `set` and `toggle`, the delay in milliseconds, 0 to 1000. Default 10.
  `toggle` sets it when the track has no delay and clears it to 0 when it has one.
- `step`: for `up` and `down`, milliseconds per press. Default 1. Up and down repeat while
  held.
- Posts `/app/session/set {track, delay}` (the body the app's own delay box sends). The
  key shows the track's delay, for example `12 ms`.
```json
{"track": "tlm", "mode": "set", "ms": 25}
```

## Clips

### clip
- `track`: required, a track (clips live on tracks, not returns).
- `slot`: 1-based clip slot number. Default 1.
- Sends `/app/clips/press` on key down and `/app/clips/release` on key up, slot counted
  from 0.
- Lights green while that slot is the one playing on its track. The plugin reads this
  from the session's `live.strips[].clip.slot` on every poll while a clip key is showing.
```json
{"track": "looper", "slot": 1}
```

### scene
- `row`: 1-based scene row. Default 1.
- Posts `/app/clips/scene {row}` (row counted from 0). Every track plays its clip in that
  row; a track with an empty slot there stops.
- Shows the scene's name from Etcher, or "Scene 3" for an unnamed row. Lights green while
  any track plays a clip in that row.
```json
{"row": 1}
```

### stopall
- `track`: optional. Empty stops every clip; a track stops only that track's clip.
- Posts `/app/clips/stop {}` or `/app/clips/stop {track}`.
- The stop picture turns red with a green dot while something it would stop is playing.
```json
{}
```

## Effects

### effect
- `chain`: the chain name, for example `TLM 103 (Ableton)`.
- `effect`: the effect's label or name. A repeated name is picked with ` #2`.
- `also`: optional list of more effects switched with it (a group). The group rule applies:
  toggled together, and if any was on they all go off.
- `mode`: `toggle` (default), `on`, `off`, `hold`.
  `hold` turns the effect on when the key goes down and off when it comes up.
```json
{"chain": "TLM 103 (Ableton)", "effect": "Censor", "mode": "hold", "name": "Censor"}
```
```json
{"chain": "TLM 103 (Ableton)", "effect": "Reverb", "also": ["Delay"], "mode": "toggle"}
```

### setting
- `chain`, `effect`: as above.
- `param`: the built-in setting ID or the exact VST3 parameter name. For VST3, pick a saved parameter from the list or type its name.
- `mode`: `set` (default) or `hold`.
- `value`: a number, the word `toggle`, or a step such as `+12` or `-3`. Empty means `toggle`.
- With `mode: "set"` the value is sent once when the key goes down.
- With `mode: "hold"` the setting is only on while the key is held. On key down the plugin
  sends `value` as a number (1 when `value` is empty, `toggle`, 0 or a `+`/`-` step, so a
  switch turns on). On key up it sends 0. This works for a looper's record button.
- For kHs Tape Stop's `Play` parameter, hold sends 0 on press and 1 on release. Set mode
  can still send `toggle` on press. The key follows Play independently of effect bypass.
```json
{"chain": "TLM 103 (Ableton)", "effect": "Pitch", "param": "semitones", "value": "+12"}
```
```json
{"chain": "TLM 103 (Ableton)", "effect": "kHs Tape Stop", "param": "Play", "mode": "hold"}
```

### voicemute, bypass, record
- `mode`: `toggle` (default), `on`, `off`.
- voicemute is the whole mic chain mute, bypass the whole chain bypass, record starts and
  stops recording.
```json
{"mode": "toggle"}
```

## Session

### addtrack
- `kind`: `track` (default) or `return`.
- `name`: optional name for the new strip. On this action it is also the key's label.
- `source`: optional, `device:<id>` for an input device or `app:<exe>` for an app.
```json
{"kind": "track", "name": "Game", "source": "app:game.exe"}
```

### undo, redo
No settings. Post `/app/undo` or `/app/redo` with `{}`, the same as Ctrl+Z and Ctrl+Y in
the app. They undo session changes (tracks, levels, sends, clips), one step per press.

## Mixer (Windows volumes)

### appvolume
- `device`: the device id; `app`: the app key; `appName`: shown name (optional).
- `mode`: `up` (default), `down`, `set`, `mute`.
- `step`: percent per press for up and down. Default 5.
- `value`: percent for `set`. Default 50.
```json
{"device": "e-speakers", "app": "spotify.exe", "mode": "up", "step": 5}
```

### devicevolume
- `device`: the device id; `deviceName`: shown name (optional).
- `mode`, `step`, `value`: as appvolume.
```json
{"device": "desktop", "mode": "mute"}
```

## Navigation

### mixer
Opens the bundled Etcher Mixer profile. No settings.

### window
Shows Etcher's window. No settings.

## Page keys (only inside the three bundled profiles)

`back`, `mslot`, `mprev`, `mnext`, `tktile`, `tkpan`, `tkmute`, `tksolo`, `tkminus`,
`tkplus`, `tksend`, `tkprev`, `tknext`, `tkfx`, `fxslot`, `fxprev`, `fxnext`. Slot, send
and effect keys carry `{"i": <0-based index>}`. They are not in the actions list, so a
migration never needs to write them.

- Etcher Mixer: Back, 12 track slots, Previous page, Next page. Press a slot to open the
  track, long press to mute it. The first slot after the last track adds a track.
- Etcher Track: Back, tile (long press opens Effects), Mute, Solo, minus, plus, Pan,
  Effects (`tkfx`), 5 send keys, Previous track, Next track. Past 5 returns the fifth send
  key becomes More and shows 4 sends per page. Minus and plus repeat while held.
- Etcher Fx: Back (returns to the track page), 12 `fxslot` keys, `fxprev` and `fxnext`.
  The slots list the chain named in the track's `effects` field (returns too), top level
  first, with racks opened one level. A short press toggles the effect through
  `/app/fx/effect {chain, effect, on:"toggle"}`. A long press does nothing.

## Glyph names

etcher, mixer, track, mute, unmuted, solo, power, volume-up, volume-down, pan, send, effect,
setting, mic, mic-off, bypass, record, add-track, back, next, prev, clip, censor, looper,
loop-record, overdub, play, stop, undo, clear, speed-up, speed-down, reverse, tape-stop,
app-volume, headphones, speakers, window, folder, pitch-up, pitch-down, beat-repeat,
widener, eq, reverb, pitch, bitcrush, radio, phone, laser, sfx, soundboard, fx, arm, scene,
stop-all, redo, delay
