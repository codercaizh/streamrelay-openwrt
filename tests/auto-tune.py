"""Verify uncapped KCP tuning, adaptive upload measurement and cached fallbacks."""
import json
import math
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import tempfile
import time


def port(kind, family):
    with socket.socket(family, kind) as sock:
        sock.bind(('::1' if family == socket.AF_INET6 else '127.0.0.1', 0))
        return sock.getsockname()[1]


def wait(path, predicate, processes, timeout=65):
    deadline = time.monotonic() + timeout
    current = None
    while time.monotonic() < deadline:
        assert all(p.poll() is None for p in processes)
        if path.exists():
            current = json.loads(path.read_text())
            if predicate(current):
                return current
        time.sleep(.15)
    raise AssertionError(current)


binary = sys.argv[1]
family = socket.AF_INET6 if '--ipv6' in sys.argv[2:] else socket.AF_INET
with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    key = root / 'key'
    key.write_bytes(os.urandom(32))
    src, dst, cache = (root / n for n in ('source.json', 'receiver.json', 'selected'))
    policy = root / 'uci'
    manual = "config relay 'main'\n option mtu '1280'\n option min_rto '180'\n"
    policy.write_text(manual)
    address = '[::1]' if family == socket.AF_INET6 else '127.0.0.1'
    kcp = f'{address}:{port(socket.SOCK_DGRAM,family)}'
    http = f'127.0.0.1:{port(socket.SOCK_STREAM,socket.AF_INET)}'
    active = []

    def start(role, *args):
        log = root / f'{role}-{time.monotonic_ns()}.log'
        with log.open('w') as stderr:
            p = subprocess.Popen([binary, '-mode', role, '-auto-policy','1','-probe','1',
                                  '-key',key,'-aes-bits','128',*args], stderr=stderr)
        active.append(p)
        return p, log

    def stop(p):
        p.terminate()
        p.wait(timeout=5)
        active.remove(p)

    try:
        source, slog = start('source','-listen',kcp,'-stats',src,'-auto-tune','1',
                             '-wire','1','-tune-cache',cache)
        waiting = wait(src, lambda t: t['tune']['state']=='waiting', active)
        assert waiting['wire_limit_mbps']==1
        receiver, rlog = start('receiver','-listen',http,'-remote',kcp,'-stats',dst)
        result = wait(src, lambda t: t['tune']['state']=='ready', active)
        t = result['tune']
        assert t['completed']==t['total']>=8
        assert t['wire_tested'] and t['policy_tested']
        assert len(cache.read_bytes())==22 and policy.read_text()==manual
        lines = slog.read_text()
        _, speed = lines.split('"event":"server-auto-speed-start"', 1)
        sizes = [int(x) for x in re.findall(r'开始 (\d+) MB 上行测速', speed)]
        pilot = t['speed_initial_mbps']
        expected = [10] + ([100] if pilot >= 100 else [50] if pilot >= 50 else [])
        assert sizes == expected, (sizes, t)
        assert t['speed_bytes'] == sizes[-1] * 1_000_000
        assert t['speed_completed'] == t['speed_rounds'] == len(sizes)
        samples = [float(x) for x in re.findall(r'交付 ([\d.]+) Mbps', speed)]
        profiles = re.findall(r'轮开始 · (MTU [^\n]+)', speed)
        assert len(profiles) == len(sizes) and len(set(profiles)) == 1
        assert profiles[0] in speed.split('KCP 协商完成 · ', 1)[1].splitlines()[0]
        assert t['delivery_mbps'] == samples[-1] > 2
        assert abs(math.floor(samples[-1]*1.20) - result['wire_limit_mbps']) <= 1
        assert '粗测' not in lines and '精测' not in lines and '出线' not in lines
        assert '"event":"server-auto-complete"' in lines
        chosen = result['policy']['configured']['revision']
        wait(dst,lambda x:(x['policy']['configured'] or {}).get('revision')==chosen,active,12)
        recvlog = rlog.read_text()
        assert '"event":"client-auto-kcp"' in recvlog
        assert '"event":"client-auto-rate"' not in recvlog
        print(f"Uncapped KCP: {t['total']} rounds, final {samples[-1]} Mbps using {sizes[-1]} MB, selected {result['wire_limit_mbps']} Mbps")

        stop(source)
        stop(receiver)
        source,_=start('source','-listen',kcp,'-stats',src,'-auto-tune','1','-tune-cache',cache)
        warm=wait(src,lambda x:x['pid']==source.pid,active)
        assert warm['tune']['state']=='waiting' and warm['wire_limit_mbps']==result['wire_limit_mbps']
        stop(source)
        source,_=start('source','-listen',kcp,'-stats',src,'-policy-file',policy,'-tune-cache',cache)
        off=wait(src,lambda x:x['pid']==source.pid,active)
        assert off['policy']['configured']['mtu']==1280
        assert off['policy']['configured']['min_rto_ms']==180
        assert off['wire_limit_mbps']==result['wire_limit_mbps']
        print('Warm restart and manual mode verified')
    finally:
        for p in list(active):
            stop(p)
