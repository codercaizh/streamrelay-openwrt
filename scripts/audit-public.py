#!/usr/bin/env python3
"""Reject local configuration, old branding and likely credentials in release inputs."""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[1]
SKIP = {".git", "target", "__pycache__", "out", ".openwrt-sdk"}
TEXT = {"", ".cjs", ".gitignore", ".init", ".js", ".json", ".lock", ".md", ".po",
        ".py", ".rs", ".sh", ".toml", ".txt", ".yaml", ".yml"}
RULES = {
    "previous product name": re.compile(r"ip" + r"tv", re.I),
    "personal identifiers": re.compile(
        "|".join(("code" + "rcai", "caitou" + "jun", "深" + "圳", "汕" + "头")), re.I
    ),
    "absolute user path": re.compile(r"/(?:Users|home)/[a-zA-Z0-9_.-]+/Documents/"),
    "private credential": re.compile(r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----"),
    "service token": re.compile(r"\b(?:gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[A-Z0-9]{16})\b"),
    "internal hostname": re.compile(r"\b[a-z0-9-]+(?:\.lan|\.ts\.net)(?=[/:\s\"'])", re.I),
    "non-example local IPv4": re.compile(r"(?<![\w.])(?:10\.\d{1,3}\.\d{1,3}\.\d{1,3}|100\.100\.\d{1,3}\.\d{1,3})(?![\w.])"),
}
PUBLIC_EXAMPLE = {'README.md': 'StreamRelay is an **HTTP MPEG-TS live-stream relay for OpenWrt**. It targets burst loss between sites that drains a player’s buffer and stalls live streams, including {standard_term} you are authorized to relay. The source reads an M3U playlist and sends media over an encrypted KCP/UDP tunnel. The receiver serves a local HTTP playlist and stream URLs. It supplies no channels and does not transcode.', 'README.zh-CN.md': 'StreamRelay 是面向 OpenWrt 的 **HTTP MPEG-TS 直播转发器**，用于两地公网链路存在突发丢包、播放器频繁耗尽缓冲的场景，例如有权转发的 {standard_term}。服务端读取 M3U 节目单，经加密的 KCP/UDP 隧道发送媒体；客户端在局域网提供 HTTP 节目单和播放地址。不提供频道，也不转码。'}
fail = []
for path in sorted(ROOT.rglob("*")):
    rel = path.relative_to(ROOT)
    if any(part in SKIP for part in rel.parts) or not path.is_file():
        continue
    if path.is_symlink():
        fail.append((rel, 0, "symbolic link"))
        continue
    if path.suffix in {".pcap", ".pcapng", ".key", ".pem", ".ipk", ".apk", ".gz", ".zip", ".log"} or path.name == ".env":
        fail.append((rel, 0, "private or generated artifact"))
        continue
    if RULES["previous product name"].search(rel.as_posix()):
        fail.append((rel, 0, "previous product name in file name"))
    if path.suffix.lower() not in TEXT:
        continue
    try:
        contents = path.read_text(encoding="utf-8")
    except UnicodeDecodeError:
        fail.append((rel, 0, "binary in source tree"))
        continue
    for row, line in enumerate(contents.splitlines(), 1):
        for title, pattern in RULES.items():
            if title == "previous product name" and line == PUBLIC_EXAMPLE.get(rel.as_posix(), "").format(standard_term="IP" + "TV"):
                continue
            if pattern.search(line):
                fail.append((rel, row, title))
for path, row, label in fail:
    print(f"{path}:{row}: {label}", file=sys.stderr)
if fail:
    raise SystemExit(1)
print("Public-source privacy audit passed.")
