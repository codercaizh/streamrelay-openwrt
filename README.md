# StreamRelay

[简体中文](README.zh-CN.md)

> **Experimental branch:** [Build and install the isolated SRT edition](docs/srt-experiment.md). The standard APK/IPK instructions below apply to the production KCP branch only.

StreamRelay is an **HTTP MPEG-TS live-stream relay for OpenWrt**. It targets burst loss between sites that drains a player’s buffer and stalls live streams, including IPTV you are authorized to relay. The source reads an M3U playlist and sends media over an encrypted KCP/UDP tunnel. The receiver serves a local HTTP playlist and stream URLs. It supplies no channels and does not transcode.

**For RTP/UDP multicast, use [rtp2http](https://github.com/oskar456/rtp2httpd)** to convert multicast to HTTP at the source. Existing HTTP MPEG-TS feeds can be used directly.

## How it compares with a TCP relay

| | Direct TCP relay | StreamRelay |
| --- | --- | --- |
| Between sites | Uses the operating system’s TCP retransmission and congestion control. Missing segments hold up in-order delivery. | Still delivers in order, but lets you tune KCP retransmission and send windows. Optional FEC can recover some losses without waiting for a retransmission. |
| When to use it | Prefer it on stable links: simpler deployment and less overhead. | Worth testing when burst loss is causing stalls. Both ends need UDP connectivity; FEC and retransmissions consume extra bandwidth, and neither solves a sustained capacity shortage. |

Players still use ordinary HTTP. StreamRelay changes **how the two sites exchange data**, not the player or video format.

## Quick start

1. **Install on both routers.** Open a successful build in **GitHub Actions** and download the artifact matching your firmware and architecture. Check its checksum, then install `streamrelay` followed by `luci-app-streamrelay`. Builds are available for Filogic (`aarch64_cortex-a53`), with IPK for OpenWrt 24.10.5 and APK for 25.12.2.
2. **Set up the source.** In LuCI, go to **Services → StreamRelay**, choose **Source**, and enter the original HTTP M3U playlist URL. Leave the UDP listen port at `2100` to start. Click **Generate random key** once.
3. **Set up the receiver.** Choose **Receiver**, enter the source’s reachable IP or hostname and UDP port `2100`, and paste that same key. Leave the local HTTP port at `5142` to start.
4. **Enable and play.** Select **Enable service** and **Save & Apply** on both routers. Once the receiver shows **Connected**, open `http://RECEIVER_LAN_IP:5142/playlist.m3u` on your player. Use the **receiver’s** LAN address, not the source’s.

Allow the receiver to reach the source’s UDP port. Keep the receiver’s HTTP port on a trusted network; don’t forward it to the internet. StreamRelay doesn’t open firewall ports for you. Each instance handles one active stream, so starting another channel can interrupt the first.

## What the settings do

| Setting | What it controls |
| --- | --- |
| Upstream M3U URL / XMLTV URL | Source playlist and optional program guide. |
| UDP listen port / Source KCP port | Both ends use the same tunnel port. Enter the IP or hostname separately. |
| Shared key | Must match on both routers. Keep it out of screenshots and public configs. |
| Local HTTP port | The port the player uses to reach the receiver. |
| Startup delay / Receive and send buffers | Startup delay lets the receiver build a small reserve; the buffer settings cap queue sizes. |
| Automatic tuning / Retune | Chooses transport settings and the upload limit automatically. Retune after a network change. |
| Maximum upload speed | Manual send limit. Retransmissions and parity packets count against the bandwidth budget. |
| FEC / MTU / Windows / Retransmission | Control redundancy, packet size, data in flight, and when to resend. Start with automatic tuning. |

**Not connected?** Check both services are running, then check the source address, UDP port, firewall, and key. **Connected but not playing?** Try opening the original playlist and one channel from the source network, then check **Runtime log** on both ends.

## Screenshots

| Receiver | Source |
| --- | --- |
| ![Receiver in LuCI](docs/screenshots/receiver.png) | ![Source in LuCI](docs/screenshots/source.png) |

[MIT license](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md)
