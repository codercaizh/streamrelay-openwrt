"""Test the encrypted SRT branch using synthetic packet bytes, no real channels."""
import hashlib
import http.server
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request

binary = sys.argv[1]
# Include identifiers in each message so truncation/reordering is detectable.
payload = b''.join(
    b'\x47' + n.to_bytes(4, 'big') + bytes([n % 251]) * 183
    for n in range(14_000)
)


class Origin(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == '/playlist.m3u':
            body = b'#EXTM3U\n#EXTINF:-1,Fixture\n/media.ts\n'
        elif self.path == '/media.ts':
            body = payload
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args):
        pass


def free(kind):
    with socket.socket(socket.AF_INET, kind) as s:
        s.bind(('127.0.0.1', 0))
        return s.getsockname()[1]


def check(url):
    with urllib.request.urlopen(url, timeout=20) as r:
        return r.read()


with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    key = root / 'key'
    key.write_bytes(os.urandom(32))
    wrong = root / 'wrong'
    wrong.write_bytes(os.urandom(32))
    origin = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Origin)
    threading.Thread(target=origin.serve_forever, daemon=True).start()
    srt = f'127.0.0.1:{free(socket.SOCK_DGRAM)}'
    http = f'127.0.0.1:{free(socket.SOCK_STREAM)}'
    wrong_http = f'127.0.0.1:{free(socket.SOCK_STREAM)}'
    running = []

    def start(role, addr, k, *settings):
        logfile = root / (str(len(running)) + '.log')
        with logfile.open('w') as log:
            p = subprocess.Popen([binary, '--srt-lab', '-mode', role, '-listen', addr,
                                  '-key', str(k), '-srt-latency-ms', '80', *settings],
                                 stdout=log, stderr=log)
        running.append((p, logfile))
        return p

    try:
        start('source', srt, key, '-source-playlist',
              f'http://127.0.0.1:{origin.server_port}/playlist.m3u')
        start('receiver', http, key, '-remote', srt, '-stats', str(root/'stats'))
        for _ in range(20):
            try:
                assert check(f'http://{http}/health') == b'SRT source reachable\n'
                break
            except OSError:
                assert all(p.poll() is None for p, _ in running)
                time.sleep(.2)
        else:
            raise AssertionError('SRT health never went ready')
        playlist = check(f'http://{http}/playlist.m3u').decode()
        media = next(line for line in playlist.splitlines() if line.startswith('http:'))
        actual = check(media)
        assert actual == payload, (len(actual), len(payload))
        for _ in range(20):
            if (root/'stats').exists():
                break
            time.sleep(.1)
        t = json.loads((root/'stats').read_text())
        assert t['transport'] == 'srt' and t['srt_latency_ms'] == 80
        start('receiver', wrong_http, wrong, '-remote', srt)
        time.sleep(.25)
        try:
            check(f'http://{wrong_http}/health')
        except urllib.error.HTTPError as e:
            assert e.code == 502
        else:
            raise AssertionError('peer with wrong key was accepted')
        print(f'SRT loopback: identical {len(actual)} bytes ({hashlib.sha256(actual).hexdigest()[:12]}), playlist, health, wrong-key rejection and status passed')
    except Exception:
        for _, l in running:
            print(l.read_text(), file=sys.stderr)
        raise
    finally:
        for p, _ in running:
            p.terminate()
            p.wait(timeout=5)
        origin.shutdown()
