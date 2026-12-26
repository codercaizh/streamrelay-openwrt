"""Drop both directions of the probe path, then restore it. No live video."""
import os, sys, json, socket, subprocess, tempfile, threading, time
from pathlib import Path

with tempfile.TemporaryDirectory() as folder, socket.socket(socket.AF_INET6,socket.SOCK_DGRAM) as proxy:
    proxy.bind(('::1',36921))
    proxy.settimeout(.2)
    down=threading.Event()
    stop=threading.Event()
    def forward():
        while not stop.is_set():
            try: b,src=proxy.recvfrom(1500)
            except socket.timeout: continue
            if down.is_set(): continue
            if src[1]==36920: proxy.sendto(b, client)
            else:
                client=src
                proxy.sendto(b,('::1',36920))
    thread=threading.Thread(target=forward,daemon=True)
    thread.start()
    d=Path(folder)
    (d/'key').write_bytes(os.urandom(32))
    flags=['-probe','1','-key',str(d/'key'),'-aes-bits','128','-origin','http://127.0.0.1:36929','-fec-data','0','-fec-parity','0']
    source=subprocess.Popen([sys.argv[1],'-mode','source','-listen','[::1]:36920','-stats',str(d/'s'),*flags])
    time.sleep(.25)
    receiver=subprocess.Popen([sys.argv[1],'-mode','receiver','-remote','[::1]:36921','-listen','127.0.0.1:36922','-stats',str(d/'r'),*flags])
    def check(side,state,limit):
        start=time.monotonic()
        while time.monotonic()-start<limit:
            if (d/side).exists():
                status=json.loads((d/side).read_text())
                assert not status['streaming'] and not status['video_bytes'] and not status['dns_queries']
                if status['probe']['state']==state:
                    print(side,state,status['probe'],flush=True)
                    return
            time.sleep(.1)
        raise AssertionError((side,state,status))
    try:
        check('r','connected',65)
        check('s','connected',3)
        down.set()
        check('r','failed',65)
        check('s','disconnected',80)
        down.clear()
        check('r','connected',65)
        check('s','connected',3)
    finally:
        stop.set()
        thread.join()
        for p in [receiver,source]:
            p.terminate()
            p.wait()
