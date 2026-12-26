"""Run a 500 ms startup buffer against a timed MPEG-TS source with one pause."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request


class Origin(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        if self.path == '/playlist.m3u':
            self.wfile.write(
                ('#EXTM3U\n#EXTINF:-1 group-title="新闻,综合",测试频道 HD\n/live\n'
                 '#EXTINF:-1 tvg-name="第二频道",\n/second\n').encode()
            )
            return
        marker = bytes([0x47,0x01,1,0x30,7,0x10])
        filler = (bytes([0x47,0x1f,0xff,0x10]) + b'\xff'*184)*99
        index = 0
        start = time.monotonic()
        try:
            while True:
                if index == 75:
                    time.sleep(.4)
                pcr = index*3600
                packet = marker + (pcr>>1).to_bytes(4,'big') + bytes([0x7e | (pcr&1)<<7,0]) + b'\xff'*176
                self.wfile.write(packet+filler)
                index += 1
                time.sleep(max(0,start+index*.04-time.monotonic()))
        except (BrokenPipeError,ConnectionResetError):
            pass

    def log_message(self, *_):
        pass


binary = sys.argv[1]
remote_host = sys.argv[2] if len(sys.argv)>2 else '[::1]'
listen_host = sys.argv[3] if len(sys.argv)>3 else '[::]'
origin = ThreadingHTTPServer(('127.0.0.1',0), Origin)
threading.Thread(target=origin.serve_forever,daemon=True).start()
get = urllib.request.build_opener(urllib.request.ProxyHandler({})).open
with socket.socket() as listener, socket.socket(socket.AF_INET6, socket.SOCK_DGRAM) as kcp:
    listener.bind(('127.0.0.1',0))
    kcp.bind(('::',0))
    base = f'http://127.0.0.1:{listener.getsockname()[1]}'
    port = kcp.getsockname()[1]

with tempfile.TemporaryDirectory() as d:
    root = Path(d)
    key = root/'key'
    key.write_bytes(os.urandom(32))
    stat = root/'receiver'
    source_stat = root/'source'
    common = ['-key',key,'-fec-data','0','-fec-parity','0','-auto-policy','1','-ack-liveness','1','-probe','1']
    source_ready = threading.Event()
    tx = subprocess.Popen([binary,'-mode','source','-listen',f'{listen_host}:{port}','-stats',source_stat,
                           '-origin',f'http://127.0.0.1:{origin.server_port}',*common],
                          stderr=subprocess.PIPE, text=True)
    def source_logs():
        for line in tx.stderr:
            print(line, end='')
            if line.startswith('ready source '):
                source_ready.set()
    threading.Thread(target=source_logs,daemon=True).start()
    assert source_ready.wait(8), 'service did not listen'
    rx = subprocess.Popen([binary,'-mode','receiver','-listen',base[7:],'-lan',base,
                           '-remote',f'{remote_host}:{port}','-stats',stat,*common])
    try:
        ready = time.monotonic() + 10
        while not stat.exists() or json.loads(stat.read_text())['probe']['state'] != 'connected':
            assert tx.poll() is None and rx.poll() is None, (tx.returncode, rx.returncode)
            assert time.monotonic() < ready, 'receiver did not start'
            time.sleep(.05)
        playlist = get(base+'/playlist.m3u',timeout=5).read().decode().splitlines()
        channel, next_channel = playlist[2], playlist[4]
        snapshots = {}
        packet_index = 0
        filler = bytes([0x47, 0x1f, 0xff, 0x10]) + b"\xff" * 184
        start = time.monotonic()
        with get(channel,timeout=5) as play:
            while time.monotonic()-start < 7:
                chunk = play.read(188*32)
                assert len(chunk)==188*32 and chunk[::188]==b'G'*32
                for offset in range(0, len(chunk), 188):
                    actual = chunk[offset:offset + 188]
                    if packet_index % 100 == 0:
                        pcr = (packet_index // 100) * 3600
                        expected = (bytes([0x47, 1, 1, 0x30, 7, 0x10])
                                    + (pcr >> 1).to_bytes(4, "big")
                                    + bytes([0x7e | ((pcr & 1) << 7), 0])
                                    + b"\xff" * 176)
                    else:
                        expected = filler
                    assert actual == expected, f"TS bytes differ at packet {packet_index}"
                    packet_index += 1
                status = json.loads(stat.read_text())
                a = status.get('session',{})
                if a.get('estimated_buffer_ms') is not None:
                    assert status['prebuffer_ms']==500 and status['cpu_pct']>=0
                    assert status['probe']['heartbeat_age_ms']>=0
                    assert a['channel']=='测试频道 HD'
                    assert json.loads(source_stat.read_text())['session']['channel']=='测试频道 HD'
                    snapshots[status['ts']] = (a['startup_wait_ms'],a['estimated_buffer_ms'],a['estimated_buffer_low_ms'])
        values = list(snapshots.values())
        print('samples (startup, remaining, low) in ms:', values)
        assert len(values)>=5 and all(500<=w<750 and 0<=lo<=v for w,v,lo in values)
        assert max(v for _,v,_ in values)>=350
        assert min(lo for _,_,lo in values)<=200
        assert values[-1][1]>=350
        print(f'PASS all {packet_index} synthetic TS packets were byte-identical; buffer recovers')
        with get(next_channel,timeout=5) as play:
            deadline = time.monotonic() + 4
            while time.monotonic() < deadline:
                assert play.read(188*32)[::188]==b'G'*32
                if all(json.loads(path.read_text()).get('session',{}).get('channel')=='第二频道'
                       for path in (stat,source_stat)):
                    break
            else:
                raise AssertionError('both ends should report the new channel')
        print('PASS both ends update the channel after switching')
    finally:
        for p in (rx, tx):
            p.terminate()
            p.wait(timeout=5)
        origin.shutdown()
