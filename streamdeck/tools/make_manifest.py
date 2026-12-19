"""Builds manifest.json and the small pictures the Stream Deck app shows in its
actions list, from one table. Run it from anywhere:  python make_manifest.py

Writes into plugin/com.davidhifi.etcher.sdPlugin: manifest.json, imgs/plugin*.png,
imgs/category*.png, imgs/actions/<id>.svg and imgs/keys/<id>-<state>.svg.
Glyph pictures come from imgs/glyphs, so swapping those files and rerunning this
refreshes every picture.
"""
import json
from pathlib import Path

HERE = Path(__file__).resolve().parent
PLUGIN = HERE.parent / "plugin" / "com.davidhifi.etcher.sdPlugin"
GLYPHS = PLUGIN / "imgs" / "glyphs"
LOGO = HERE.parent.parent / "icon-preview.png"

VERSION = "1.1.1.0"
UUID = "com.davidhifi.etcher"

BASE, TEXT, RED, GREEN, MAUVE, BLUE = "#1E1E2E", "#CDD6F4", "#F38BA8", "#A6E3A1", "#CBA6F7", "#89B4FA"

# id, name, glyph, tooltip, two_states, visible
ACTIONS = [
    ("mute", "Mute track", "mute", "Mute or unmute a track or return.", True, True),
    ("solo", "Solo track", "solo", "Solo or unsolo a track or return.", True, True),
    ("trackon", "Track on", "power", "Shows whether a track or return is playing, and mutes it.", True, True),
    ("volume", "Volume", "volume-up", "Set, raise or lower a track's volume. Hold a step key to repeat.", False, True),
    ("pan", "Pan", "pan", "Set, nudge or centre a track's pan.", False, True),
    ("send", "Send", "send", "Turn a send on or off, or set its level.", False, True),
    ("effect", "Effect", "effect", "Switch an effect, or a group of effects, on or off. Hold mode is on while the key is down.", True, True),
    ("setting", "Effect setting", "setting", "Change one setting of an effect.", True, True),
    ("voicemute", "Voice mute", "mic-off", "Mute the whole mic chain.", True, True),
    ("bypass", "Bypass", "bypass", "Bypass the whole mic chain.", True, True),
    ("record", "Record", "record", "Start or stop recording.", False, True),
    ("addtrack", "Add track", "add-track", "Add a new track or return.", False, True),
    ("mixer", "Etcher Mixer", "mixer", "Open the Etcher mixer pages on this deck.", False, True),
    ("window", "Show Etcher", "window", "Bring Etcher's window to the front.", False, True),
    ("clip", "Clip", "clip", "Play a clip slot while the key is held. Lights while that clip plays.", True, True),
    ("scene", "Scene", "scene", "Launch a scene row: every track plays its clip in that row. Lights while the row plays.", True, True),
    ("stopall", "Stop clips", "stop-all", "Stop every playing clip, or one track's clip.", True, True),
    ("arm", "Arm track", "arm", "Arm or disarm a track for recording. Lights when armed.", True, True),
    ("monitor", "Monitor", "headphones", "Turn a track's input monitoring on or off.", True, True),
    ("trackdelay", "Track delay", "delay", "Set, switch or nudge a track's delay in milliseconds. Shows the delay.", True, True),
    ("undo", "Undo", "undo", "Undo the last change in Etcher.", False, True),
    ("redo", "Redo", "redo", "Redo the change you just undid.", False, True),
    ("appvolume", "App volume", "app-volume", "Change one app's Windows volume.", False, True),
    ("devicevolume", "Device volume", "speakers", "Change a device's Windows volume.", False, True),
    ("back", "Back", "back", "Go back to the previous page.", False, False),
    ("mslot", "Mixer slot", "track", "Mixer page: one track.", False, False),
    ("mprev", "Mixer previous page", "prev", "Mixer page: previous page.", False, False),
    ("mnext", "Mixer next page", "next", "Mixer page: next page.", False, False),
    ("tktile", "Track tile", "track", "Track page: the selected track.", False, False),
    ("tkpan", "Track pan", "pan", "Track page: pan.", False, False),
    ("tkmute", "Track mute", "mute", "Track page: mute.", False, False),
    ("tksolo", "Track solo", "solo", "Track page: solo.", False, False),
    ("tkminus", "Track minus", "volume-down", "Track page: lower the selected item.", False, False),
    ("tkplus", "Track plus", "volume-up", "Track page: raise the selected item.", False, False),
    ("tksend", "Track send", "send", "Track page: one send.", False, False),
    ("tkprev", "Track previous", "prev", "Track page: previous track.", False, False),
    ("tknext", "Track next", "next", "Track page: next track.", False, False),
    ("tkfx", "Track effects", "fx", "Track page: open this track's effects.", False, False),
    ("fxslot", "Effect slot", "effect", "Effects page: one effect of the chain.", False, False),
    ("fxprev", "Effects previous page", "prev", "Effects page: previous page.", False, False),
    ("fxnext", "Effects next page", "next", "Effects page: next page.", False, False),
]

PROFILES = ["EtcherMixer", "EtcherTrack", "EtcherFx"]


def glyph(name, colour):
    p = GLYPHS / f"{name}.svg"
    return p.read_text(encoding="utf-8").replace("currentColor", colour)


def inner(svg):
    a = svg.index(">") + 1
    b = svg.rindex("</svg>")
    return svg[a:b]


def stroke_attrs():
    return 'fill="none" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"'


def action_icon(g):
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" {stroke_attrs()} stroke="{TEXT}">'
        f"{inner(glyph(g, TEXT))}</svg>\n"
    )


def key_image(g, colour):
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 72 72">'
        f'<rect x="1" y="1" width="70" height="70" rx="10" fill="{BASE}" stroke="#313244" stroke-width="2"/>'
        f'<g transform="translate(18 18) scale(1.5)" {stroke_attrs()} stroke="{colour}">{inner(glyph(g, colour))}</g>'
        "</svg>\n"
    )


def main():
    (PLUGIN / "imgs" / "actions").mkdir(parents=True, exist_ok=True)
    (PLUGIN / "imgs" / "keys").mkdir(parents=True, exist_ok=True)
    actions = []
    for aid, name, g, tip, two, visible in ACTIONS:
        (PLUGIN / "imgs" / "actions" / f"{aid}.svg").write_text(action_icon(g), encoding="utf-8")
        states = []
        n = 2 if two else 1
        for i in range(n):
            colour = [GREEN, RED][i] if two else (MAUVE if not visible else TEXT)
            (PLUGIN / "imgs" / "keys" / f"{aid}-{i}.svg").write_text(key_image(g, colour), encoding="utf-8")
            states.append({"Image": f"imgs/keys/{aid}-{i}", "ShowTitle": False})
        a = {
            "Name": name,
            "UUID": f"{UUID}.{aid}",
            "Icon": f"imgs/actions/{aid}",
            "Tooltip": tip,
            "PropertyInspectorPath": "pi/pi.html",
            "Controllers": ["Keypad"],
            "DisableAutomaticStates": True,
            "SupportedInMultiActions": visible,
            "UserTitleEnabled": False,
            "States": states,
        }
        if not visible:
            a["VisibleInActionsList"] = False
        actions.append(a)

    manifest = {
        "SDKVersion": 2,
        "Name": "Etcher",
        "Description": "Run the Etcher audio router from your Stream Deck: tracks, sends, effects and the mixer pages.",
        "Author": "DavidHiFi",
        "Version": VERSION,
        "URL": "https://github.com/DavidHiFi",
        "Icon": "imgs/plugin",
        "Category": "Etcher",
        "CategoryIcon": "imgs/category",
        "CodePath": "bin/etcher-deck.exe",
        "CodePathWin": "bin/etcher-deck.exe",
        "OS": [{"Platform": "windows", "MinimumVersion": "10"}],
        "Software": {"MinimumVersion": "6.5"},
        "Profiles": [
            {
                "Name": f"profiles/{p}",
                "DeviceType": 0,
                "Readonly": False,
                "AutoInstall": False,
                "DontAutoSwitchWhenInstalled": True,
            }
            for p in PROFILES
        ],
        "Actions": actions,
    }
    (PLUGIN / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")

    try:
        from PIL import Image

        logo = Image.open(LOGO).convert("RGBA")
        for stem, sizes in (("plugin", (256, 512)), ("category", (28, 56))):
            logo.resize((sizes[0], sizes[0]), Image.LANCZOS).save(PLUGIN / "imgs" / f"{stem}.png")
            logo.resize((sizes[1], sizes[1]), Image.LANCZOS).save(PLUGIN / "imgs" / f"{stem}@2x.png")
    except Exception as e:  # pictures are optional for a test build
        print("logo pictures skipped:", e)
    print(f"manifest with {len(actions)} actions written")


if __name__ == "__main__":
    main()
