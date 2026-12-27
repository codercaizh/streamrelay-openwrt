# StreamRelay

[简体中文](README.zh-CN.md)

StreamRelay is an **HTTP MPEG-TS live-stream relay for OpenWrt**. It targets burst loss between sites that drains a player’s buffer and stalls live streams, including IPTV you are authorized to relay. The source reads an M3U playlist and sends media over an encrypted KCP/UDP tunnel. The receiver serves a local HTTP playlist and stream URLs. It supplies no channels and does not transcode.

**For RTP/UDP multicast, use [rtp2http](https://github.com/oskar456/rtp2httpd)** to convert multicast to HTTP at the source. Existing HTTP MPEG-TS feeds can be used directly.

## How it compares with a TCP relay

| | Direct TCP relay | StreamRelay |
| --- | --- | --- |
| Between sites | Uses the operating system’s TCP retransmission and congestion control. Missing segments hold up in-order delivery. | Uses fixed KCP settings for retransmission and in-order delivery. |
| When to use it | Prefer it on stable links: simpler deployment and less overhead. | Worth testing when burst loss is causing stalls. Both ends need UDP connectivity. Retransmissions consume extra bandwidth and cannot solve a sustained capacity shortage. |

Players still use ordinary HTTP. StreamRelay changes **how the two sites exchange data**, not the player or video format.

## Quick start

Upgrade both peers and LuCI together. The Rust relay uses upstream KCP with a 1420-byte UDP payload limit including encryption, a 10 ms interval and receive windows of 2048. Source and receiver use send windows of 2048 and 768 respectively. Both use a fast resend threshold of 3. KCP adjusts its RTO based on RTT and its variation. The live sender starts with a 70 ms floor or reuses a floor learned for the same peer IP within 120 seconds. It groups first-transmission ACK delays into 10 ms buckets and keeps each peak. With at least 1,000 samples in the last 30 seconds, it targets P99.9 plus 10 ms once per second, bounded below by 30 ms. Increases apply immediately and decreases are limited to 1 ms per second. The result stays in memory. The receiver and non-live sessions use the upstream no-delay minimum.

FEC, parameter synchronization, automatic speed tests and media pacing have been removed. The relay ignores UCI settings for removed features. Remove their standalone flags. Existing manual upload limits still apply. KCP congestion control is disabled. Bursts can saturate a shared uplink, so consider queue management on the router.

Linux receivers use UDP GRO when available and authenticate each datagram separately. The KCP timeout counter excludes fast retransmissions. The separate receive queue, PCR estimates and live.jsonl history have been removed.

1. **Install on both routers.** Open a successful build in **GitHub Actions** and download the artifact matching your firmware and architecture. Check its checksum, then install `streamrelay` followed by `luci-app-streamrelay`. Builds are available for Filogic (`aarch64_cortex-a53`), with IPK for OpenWrt 24.10.5 and APK for 25.12.2.
2. **Set up the source.** In LuCI, go to **Services → StreamRelay**, choose **Source**, and enter the original HTTP M3U playlist URL. Leave the UDP listen port at `2100` to start. Click **Generate random key** once.
3. **Set up the receiver.** Choose **Receiver**, enter the source’s reachable IP or hostname and UDP port `2100`, and paste that same key. Leave the local HTTP port at `5142` to start.
4. **Enable and play.** Select **Enable service** and **Save & Apply** on both routers. Once the receiver shows **Connected**, open `http://RECEIVER_LAN_IP:5142/playlist.m3u` on your player. Use the **receiver’s** LAN address, not the source’s.

Allow the receiver to reach the source’s UDP port. Keep the receiver’s HTTP port on a trusted network; don’t forward it to the internet. StreamRelay doesn’t open firewall ports for you. Each instance handles one active stream, so starting another channel can interrupt the first.

### Firmware upgrades

The updated core package stores the shared key as a 64-character hexadecimal `key_hex` option in the root-only UCI file `/etc/config/streamrelay` (mode `0600`). Previously saved keys are migrated automatically on package installation or service startup. Old key files remain available for restoring an older configuration. When you keep settings during an upgrade, the UCI file and any retained legacy files are backed up. Inspect the list with `sysupgrade -l | grep streamrelay` and keep the backup private: the hexadecimal key is not encrypted. A reset or `sysupgrade -n` does not preserve settings. If the new firmware does not include StreamRelay, reinstall both packages after upgrading.

## What the settings do

| Setting | What it controls |
| --- | --- |
| Upstream M3U URL / XMLTV URL | Source playlist and optional program guide. |
| UDP listen port / Source KCP port | Both ends use the same tunnel port. Enter the IP or hostname separately. |
| Shared key | Must match on both routers. Keep it out of screenshots and public configs. |
| Local HTTP port | The port the player uses to reach the receiver. |
| Startup delay / Send buffer | The receiver waits before starting playback. The send buffer limits the upstream queue. |
| Maximum upload speed (Mbps) | Source only. Set `wire_mbps` or `--wire` to 0 (default) for unlimited upload, or 1–65535 to cap aggregate KCP traffic including retransmissions and IP/UDP headers. |

**Not connected?** Check both services are running, then check the source address, UDP port, firewall, and key. **Connected but not playing?** Try opening the original playlist and one channel from the source network, then check **Runtime log** on both ends.

## Screenshots

| Receiver | Source |
| --- | --- |
| ![Receiver in LuCI](docs/screenshots/receiver.png) | ![Source in LuCI](docs/screenshots/source.png) |

[MIT license](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md)
