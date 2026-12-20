"""Exercise Tape Stop using a real Stream Deck plugin and two loopback servers."""

import argparse
import base64
import hashlib
import json
import os
import queue
import socket
import struct
import subprocess
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

CHAIN = "TLM 103 (Ableton)"
EFFECT = "kHs Tape Stop"
DEVICE = "fixture-deck"
UUID = "fixture-plugin"
ENDPOINT = "/app/fx/effect"
TIMEOUT = 8


class Etcher(BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def reply(self, data, status=200):
        body = json.dumps(data).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        with self.server.lock:
            data = self.server.fx if self.path.split("?", 1)[0] == "/app/fx" else {"session": {"tracks": []}, "running": True}
            self.reply(data)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.posts.put((self.path, body))
        if self.path != ENDPOINT or body.get("chain") != CHAIN or body.get("effect") != EFFECT:
            self.reply({"ok": False}, 400)
            return
        with self.server.lock:
            effect = self.server.effect
            if "on" in body:
                value = body["on"]
                effect["on"] = not effect["on"] if value == "toggle" else value
            if "Play" in body.get("params", {}):
                value = body["params"]["Play"]
                effect["params"]["Play"] = 1 - effect["params"]["Play"] if value == "toggle" else value
        self.reply({"ok": True})


class Deck:
    def __init__(self, sock):
        self.sock = sock
        self.events = queue.Queue()
        self.own = {}
        self.stream = sock.makefile("rb")
        request = self.stream.readline()
        if not request.startswith(b"GET "):
            raise ValueError(f"Unexpected WebSocket request: {request!r}")
        headers = {}
        while line := self.stream.readline().strip():
            key, value = line.split(b":", 1)
            headers[key.lower()] = value.strip()
        accept = hashlib.sha1(headers[b"sec-websocket-key"] + b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11")
        sock.sendall(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n"
            b"Connection: Upgrade\r\nSec-WebSocket-Accept: "
            + base64.b64encode(accept.digest()) + b"\r\n\r\n"
        )
        sock.settimeout(None)
        self.reader = threading.Thread(target=self.read_events, daemon=True)
        self.reader.start()

    def read_events(self):
        try:
            while head := self.stream.read(2):
                first, second = head
                size = second & 127
                if size == 126:
                    size = struct.unpack("!H", self.stream.read(2))[0]
                elif size == 127:
                    size = struct.unpack("!Q", self.stream.read(8))[0]
                mask = self.stream.read(4) if second & 128 else None
                body = self.stream.read(size)
                if mask:
                    body = bytes(value ^ mask[i % 4] for i, value in enumerate(body))
                opcode = first & 15
                if opcode == 8:
                    break
                if opcode == 1:
                    self.events.put(json.loads(body))
                elif opcode == 10:
                    if not mask or not first & 0x80:
                        raise ValueError("Expected a masked, complete Pong")
                    self.events.put({"event": "pong", "payload": body})
        except (ValueError, OSError, struct.error) as error:
            self.events.put(error)

    def close(self):
        try:
            self.sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        self.reader.join(TIMEOUT)
        self.stream.close()

    def send(self, message, *, split=False):
        body = json.dumps(message).encode()
        opcode = 0x81
        if split:
            # A heartbeat between fragments must not swallow the release.
            prefix, body = body[:10], body[10:]
            self.sock.sendall(bytes((0x01, len(prefix))) + prefix + b"\x89\x00")
            assert self.wait("pong")["payload"] == b""
            opcode = 0x80
        header = bytes((opcode, len(body))) if len(body) < 126 else bytes((opcode, 126)) + struct.pack("!H", len(body))
        self.sock.sendall(header + body)

    def key(self, event, context, *, split=False):
        action, settings, state = self.own[context]
        self.send({
            "event": event,
            "action": f"com.davidhifi.etcher.{action}",
            "context": context,
            "device": DEVICE,
            "payload": {"settings": settings, "coordinates": {"column": 0, "row": 0},
                        "state": state, "userDesiredState": 1 - state,
                        "isInMultiAction": False, "controller": "Keypad"},
        }, split=split)

    def wait(self, event, context=None):
        while True:
            try:
                got = self.events.get(timeout=TIMEOUT)
            except queue.Empty:
                raise AssertionError(f"Missing {event} for {context}") from None
            if isinstance(got, Exception):
                raise got
            if got.get("context") in self.own and got["event"] in ("setImage", "setTitle", "showAlert"):
                raise AssertionError(f"Unexpected {got['event']} on {got['context']}")
            if got["event"] == event and got.get("context") == context:
                return got
            if got["event"] == "setState" and got.get("context") in self.own:
                raise AssertionError(f"Unexpected state on {got['context']}: {got}")

    def state(self, context, expected):
        actual = self.wait("setState", context)["payload"]["state"]
        assert actual == expected, (context, expected, actual)
        action, settings, _state = self.own[context]
        self.own[context] = (action, settings, actual)


def verify(deck, http):
    assert deck.wait("registerPlugin")["uuid"] == UUID
    heartbeat = b"etcher-probe\x00\xff"
    deck.sock.sendall(bytes((0x89, len(heartbeat))) + heartbeat)
    assert deck.wait("pong")["payload"] == heartbeat
    deck.send({"event": "deviceDidConnect", "device": DEVICE,
               "deviceInfo": {"type": 0, "size": {"columns": 5, "rows": 3}, "name": "Fixture"}})

    def press(event, context, update, state):
        deck.key(event, context, split=event == "keyUp" and context == "setting-hold")
        try:
            actual = http.posts.get(timeout=TIMEOUT)
        except queue.Empty:
            raise AssertionError(f"No Etcher request from {context} {event}") from None
        expected = (ENDPOINT, {"chain": CHAIN, "effect": EFFECT, **update})
        assert actual == expected, (context, event, expected, actual)
        # The first artwork (state 0) means on for custom keys.
        deck.state(context, 1 - state)
        print(f"{context} {event}: {json.dumps(actual[1])}, key state {1 - state}", flush=True)

    for action, field, initial in (("effect", "on", 0), ("setting", "Play", 1)):
        for mode in ("hold", "toggle"):
            context = f"{action}-{mode}"
            settings = {"chain": CHAIN, "effect": EFFECT, "mode": mode, "face": "own"}
            if action == "setting":
                settings.update(param="play", value="toggle")
            deck.own[context] = (action, settings, 1 - initial)
            deck.key("willAppear", context)
            deck.state(context, 1 - initial)
            for cycle in range(2):
                down = 1 - initial if mode == "hold" or cycle == 0 else initial
                value = "toggle" if mode == "toggle" else (bool(down) if field == "on" else down)
                press("keyDown", context, {"on": value} if field == "on" else {"params": {field: value}}, down)
                if mode == "hold":
                    press("keyUp", context, {"on": bool(initial)} if field == "on" else {"params": {field: initial}}, initial)
                else:
                    deck.key("keyUp", context)
                    try:
                        unexpected = http.posts.get(timeout=0.4)
                    except queue.Empty:
                        continue
                    raise AssertionError(f"Toggle sent a request on keyUp: {unexpected}")
            deck.key("willDisappear", context)


    # The key can disappear without a keyUp when the USB device is removed.
    context = "held-at-disconnect"
    deck.own[context] = ("setting", {"chain": CHAIN, "effect": EFFECT, "param": "play",
                                    "mode": "hold", "face": "own"}, 0)
    deck.key("willAppear", context)
    deck.state(context, 0)
    press("keyDown", context, {"params": {"Play": 0}}, 0)
    deck.send({"event": "deviceDidDisconnect", "device": DEVICE})
    expected = (ENDPOINT, {"chain": CHAIN, "effect": EFFECT, "params": {"Play": 1}})
    actual = http.posts.get(timeout=TIMEOUT)
    assert actual == expected, (context, expected, actual)
    deck.key("keyUp", context)
    deck.key("willDisappear", context)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path, help="Path to the Stream Deck plugin executable")
    args = parser.parse_args()
    with ThreadingHTTPServer(("127.0.0.1", 0), Etcher) as http, socket.socket() as listener:
        http.effect = {"kind": "plugin", "name": EFFECT, "label": EFFECT, "on": False, "params": {"Play": 1}}
        http.fx = {"bypass": True, "chains": [{"name": CHAIN, "effects": [
            {"kind": "group", "label": "Vocal FX Chain", "on": True, "effects": [http.effect]}
        ]}]}
        http.lock = threading.Lock()
        http.posts = queue.Queue()
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        listener.settimeout(TIMEOUT)
        server = threading.Thread(target=http.serve_forever, daemon=True)
        server.start()
        try:
            info = {"application": {"version": "6.5.0"},
                    "devices": [{"id": DEVICE, "type": 0, "size": {"columns": 5, "rows": 3}}]}
            env = dict(os.environ, ETCHER_ADDR=f"127.0.0.1:{http.server_port}")
            with subprocess.Popen(
                [str(args.exe.resolve(strict=True)), "-port", str(listener.getsockname()[1]),
                 "-pluginUUID", UUID, "-registerEvent", "registerPlugin", "-info", json.dumps(info)],
                env=env, stdin=subprocess.DEVNULL, creationflags=subprocess.CREATE_NO_WINDOW,
            ) as child:
                try:
                    sock, _address = listener.accept()
                    with sock:
                        sock.settimeout(TIMEOUT)
                        deck = Deck(sock)
                        try:
                            verify(deck, http)
                        finally:
                            deck.close()
                    assert child.wait(timeout=TIMEOUT) == 0
                    assert http.posts.empty(), "Released the held key more than once"
                finally:
                    if child.poll() is None:
                        child.kill()
        finally:
            http.shutdown()
            server.join()
    print("Passed Tape Stop hold and toggle tests for the effect and its Play setting.")


if __name__ == "__main__":
    main()
