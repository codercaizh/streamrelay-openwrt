#include <srt/srt.h>
#include <stdint.h>
#include <string.h>
struct sr_stats {
    int64_t retrans_bytes;
    int64_t recv_loss_packets, recv_drop_packets, send_drop_packets;
    uint64_t wire_sent, wire_received;
    double rtt_ms, send_mbps, recv_mbps;
};

int sr_configure(SRTSOCKET s, const char *key, int sender, int latency, int64_t max_bw, int ipv6)
{
    SRT_TRANSTYPE live = SRTT_LIVE;
    int timeout = 5000;
    int payload = 1316;
    int key_bytes = 16;
    int enforced = 1;
    int late = 1;
    int ipv6_only = 0;
#define SET(opt, value) do { if (srt_setsockflag(s, opt, &(value), sizeof(value)) < 0) return -1; } while (0)
    SET(SRTO_TRANSTYPE, live);
    SET(SRTO_SENDER, sender);
    SET(SRTO_LATENCY, latency);
    SET(SRTO_PAYLOADSIZE, payload);
    SET(SRTO_SNDTIMEO, timeout);
    SET(SRTO_RCVTIMEO, timeout);
    SET(SRTO_PBKEYLEN, key_bytes);
    SET(SRTO_ENFORCEDENCRYPTION, enforced);
    SET(SRTO_TLPKTDROP, late);
    if (sender && max_bw > 0) { SET(SRTO_MAXBW, max_bw); }
    if (ipv6 && sender) { SET(SRTO_IPV6ONLY, ipv6_only); }
#undef SET
    return srt_setsockflag(s, SRTO_PASSPHRASE, key, 64);
}
int sr_set_id(SRTSOCKET s, const char *id, int n)
{
    return srt_setsockflag(s, SRTO_STREAMID, id, n);
}
int sr_get_id(SRTSOCKET s, char *id, int n)
{
    if (srt_getsockflag(s, SRTO_STREAMID, id, &n) < 0)
        return -1;
    return n;
}
int sr_collect(SRTSOCKET s, struct sr_stats *out)
{
    SRT_TRACEBSTATS st = {0};
    if (srt_bstats(s, &st, 0) < 0) return -1;
    *out = (struct sr_stats) {
        .retrans_bytes = st.byteRetransTotal,
        .recv_loss_packets = st.pktRcvLossTotal,
        .recv_drop_packets = st.pktRcvDropTotal,
        .send_drop_packets = st.pktSndDropTotal,
        .wire_sent = st.byteSentTotal,
        .wire_received = st.byteRecvTotal,
        .rtt_ms = st.msRTT,
        .send_mbps = st.mbpsSendRate,
        .recv_mbps = st.mbpsRecvRate,
    };
    return 0;
}

int sr_send(SRTSOCKET s, const char *b, int n)
{
    SRT_MSGCTRL ctrl = srt_msgctrl_default;
    return srt_sendmsg2(s, b, n, &ctrl);
}
int sr_recv(SRTSOCKET s, char *b, int n)
{
    SRT_MSGCTRL ctrl = srt_msgctrl_default;
    return srt_recvmsg2(s, b, n, &ctrl);
}
