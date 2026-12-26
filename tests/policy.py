"""Check negotiation across a live UCI update. Pass relay and tests/origin.rs binaries."""
import json, os, subprocess, sys, tempfile, time, urllib.request
from pathlib import Path

binary, origin = sys.argv[1:]
base = 'http://127.0.0.1:36312'
get = urllib.request.build_opener(urllib.request.ProxyHandler({})).open
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    key = root / 'key'
    key.write_bytes(os.urandom(32))
    policy = root / 'uci'
    def apply(mtu, wnd, data, parity):
        temp = root / 'new'
        temp.write_text(f"config relay 'main'\n option mtu '{mtu}'\n option sndwnd '{wnd}'\n"
                        f" option fec_data '{data}'\n option fec_parity '{parity}'\n")
        temp.replace(policy)

    def wait(role, pred, stream=None):
        end = time.monotonic()+5
        x = None
        while time.monotonic()<end:
            path = root / role
            if path.exists():
                x = json.loads(path.read_text())['policy']
                if pred(x):
                    return x
            if stream:
                assert stream.read(65536)==b'G'*65536
            else:
                time.sleep(.05)
        raise AssertionError(x)

    apply(1420,1536,0,0)
    processes = [subprocess.Popen([origin])]
    logs = {}
    def start(role,*args):
        log = (root / (role + '.log'))
        logs[role] = log
        with log.open('w') as stderr:
            processes.append(subprocess.Popen([binary,'-mode',role,'-key',key,'-auto-policy','1',
                       '-probe','1','-aes-bits','128','-stats',root/role,*args],stderr=stderr))
    try:
        time.sleep(.3)
        start('source','-origin','http://127.0.0.1:36080','-policy-file',policy,'-listen','[::1]:36311')
        time.sleep(.5)
        start('receiver','-remote','[::1]:36311','-listen',base[7:],'-lan',base,
              '-mtu','600','-rcvwnd','16','-fec-data','4','-fec-parity','2')
        old = wait('receiver',lambda p:p['full']==1)['configured']
        assert old['mtu']==1420 and old['fec_data']==0
        url = get(base+'/playlist.m3u',timeout=5).read().decode().splitlines()[1]
        with get(url,timeout=6) as live:
            wait('receiver',lambda p:p['active']==old and p['matched']>=2,live)
            apply(1200,1024,10,1)
            assert b'10+1' in get(base+'/health',timeout=5).read()
            x = wait('receiver',lambda p:p['state']=='next',live)
            assert x['active']==old and x['full']==2
            new = x['configured']
            assert new['mtu']==1200 and new['sndwnd']==1024
            assert live.read(4<<20)==b'G'*(4<<20)
        time.sleep(1)
        with get(url,timeout=6) as live:
            wait('receiver',lambda p:p['state']=='synced' and p['active']==new,live)
            apply(1200,1024,10,0)
            assert b'10+1' in get(base+'/health',timeout=5).read()
            wait('source',lambda p:p['state']=='invalid' and p['configured']==new,live)
        events = {r:[json.loads(line.split(' ',1)[1]) for line in log.read_text().splitlines()
                     if line.startswith('negotiation ')] for r,log in logs.items()}
        assert sum(e['event']=='client-policy-initial' for e in events['receiver']) == 1
        assert [e['detail']['mtu'] for e in events['receiver'] if e['event']=='client-policy-changed'] == [1200]
        assert [e['detail']['mtu'] for e in events['receiver'] if e['event']=='client-live-policy'] == [1420, 1200]
        assert all(e['detail']['sndwnd']==768 for e in events['receiver'] if e['event']=='client-live-policy')
        assert any(e['event']=='server-policy-invalid' for e in events['source'])
        print('PASS active stream preserved, initial and changed policies logged, invalid update rejected')
    finally:
        for p in processes:
            p.terminate()
        for p in processes:
            p.wait()
