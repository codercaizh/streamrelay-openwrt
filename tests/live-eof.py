"""Exercise clean EOF and truncated upstream over two real loopback peers."""
from http.client import IncompleteRead
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request

PAYLOAD = bytes(range(188)) * 99 + b"final-partial-block"
GET = urllib.request.build_opener(urllib.request.ProxyHandler({})).open
FIXTURE = b"#EXTM3U\n#EXTINF:-1,Finite\n/finite\n#EXTINF:-1,Truncated\n/truncated\n"

class Origin(BaseHTTPRequestHandler):
    def do_GET(self):
        body = FIXTURE if self.path == "/playlist.m3u" else PAYLOAD
        self.send_response(200)
        self.send_header("Content-Length", str(len(body) + (2048 if self.path == "/truncated" else 0)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass

def free_port(family, kind, addr):
    with socket.socket(family, kind) as s:
        s.bind((addr, 0))
        return s.getsockname()[1]

with tempfile.TemporaryDirectory() as d, ThreadingHTTPServer(("127.0.0.1", 0), Origin) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    key = Path(d) / "key"
    key.write_bytes(os.urandom(32))
    remote = f"127.0.0.1:{free_port(socket.AF_INET, socket.SOCK_DGRAM, '127.0.0.1')}"
    address = f"127.0.0.1:{free_port(socket.AF_INET, socket.SOCK_STREAM, '127.0.0.1')}"
    base = f"http://{address}"
    standard = [sys.argv[1], "-key", str(key), "-aes-bits", "128", "-ack-liveness", "1", "-auto-policy", "1", "-fec-data", "0", "-fec-parity", "0"]
    procs = []
    try:
        procs.append(subprocess.Popen(standard + ["-mode", "source", "-listen", remote, "-origin", f"http://127.0.0.1:{server.server_port}"]))
        procs.append(subprocess.Popen(standard + ["-mode", "receiver", "-listen", "[::]:" + address.rsplit(":", 1)[1], "-remote", remote, "-prebuffer-ms", "500", "-recv-mib", "1", "-chunk-size", "1024"]))
        for _ in range(50):
            try:
                with GET(base + "/health", timeout=0.5) as response:
                    assert response.status == 200
                break
            except (OSError, urllib.error.URLError):
                time.sleep(0.1)
        else:
            raise AssertionError("receiver did not become ready")
        with GET(base + "/playlist.m3u", timeout=3) as response:
            urls = [line for line in response.read().decode().splitlines() if line.startswith("http")]
        assert len(urls) == 2 and all(line.startswith(base + "/live/") for line in urls), urls
        v6 = "http://[::1]:" + address.rsplit(":", 1)[1]
        with GET(v6 + "/playlist.m3u", timeout=3) as response:
            v6_links = [line for line in response.read().decode().splitlines() if line.startswith("http")]
        assert [link.replace(v6, base, 1) for link in v6_links] == urls, v6_links
        start = time.monotonic()
        with GET(urls[0], timeout=5) as live:
            assert live.read() == PAYLOAD
        assert time.monotonic() - start < 4, "clean EOF should finish before idle timeout"
        with GET(urls[1], timeout=5) as live:
            try:
                live.read()
            except IncompleteRead:
                pass
            else:
                raise AssertionError("truncated upstream was misreported as a complete transfer")
        print("PASS clean chunked EOF, byte identity and truncated-source failure")
    finally:
        for proc in reversed(procs):
            proc.terminate()
            proc.wait(timeout=5)
        server.shutdown()
