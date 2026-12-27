"""Confirm live ACK-based liveness and the idle-only probe schedule."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import urllib.request

binary, origin = sys.argv[1:]
get = urllib.request.build_opener(urllib.request.ProxyHandler({})).open
base = 'http://127.0.0.1:36171'

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    key = root / 'key'
    key.write_bytes(os.urandom(32))
    common = ['-key', key, ]
    processes = []
    def status(role):
        return json.loads((root/role).read_text())
    def wait(predicate, seconds):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            try:
                if predicate():
                    return
            except FileNotFoundError:
                pass
            time.sleep(.05)
        raise AssertionError({p:status(p) for p in ('source','receiver')})
    try:
        processes.append(subprocess.Popen([origin]))
        time.sleep(.3)
        processes.append(subprocess.Popen([binary, '-mode','source', '-origin','http://127.0.0.1:36080',
                                        '-listen','[::1]:36170', '-stats',root/'source', *common]))
        time.sleep(.3)
        processes.append(subprocess.Popen([binary, '-mode','receiver','-listen',base[7:],
                                        '-lan',base, '-remote','[::1]:36170', '-stats',root/'receiver', *common]))
        wait(lambda: status('receiver')['probe']['received'] > 0, 5)
        idle_sent = status('receiver')['probe']['sent']
        url = get(base+'/playlist.m3u',timeout=6).read().decode().splitlines()[1]
        until = time.monotonic()+64
        with get(url,timeout=5) as media:
            conv = None
            while time.monotonic() < until:
                assert media.read(1<<20) == b'G'*(1<<20)
                for role in ('source','receiver'):
                    snapshot = status(role)
                    if not snapshot.get('session',{}).get('conversation'):
                        continue
                    session = snapshot['session']
                    conv = session['conversation'] if conv is None else conv
                    assert session['conversation']==conv, snapshot
                    if role=='receiver':
                        assert session['acked_bytes'] <= 56, session
                        assert snapshot['probe']['sent']==idle_sent, snapshot
            final = status('receiver')
            assert final['probe']['activity']=='stream' and final['probe']['state']=='connected', final
            assert status('source')['session']['acked_bytes'] > 10_000_000
        # A normal player disconnect must beat the 7-second ACK timeout.
        wait(lambda: not status('source')['streaming'], 3)
        wait(lambda: status('receiver')['probe']['sent'] > idle_sent
             and status('receiver')['probe']['activity']=='probe', 8)
        print('PASS 64 seconds without a live heartbeat, ACK progress sustained playback, idle probe resumed')
    finally:
        for p in reversed(processes):
            p.terminate()
            p.wait(timeout=5)
