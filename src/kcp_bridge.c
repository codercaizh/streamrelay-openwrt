// Keep the upstream control block opaque to Rust.
#include "ikcp.h"
#include <stdint.h>

void relay_stream(ikcpcb *k) {
    k->stream = 1;
}

// Refresh KCP time without flushing retransmits ahead of queued ACKs.
void relay_flush(ikcpcb *k, uint32_t now) {
    k->current = now;
    ikcp_flush(k);
}

void relay_floor(ikcpcb *k, uint32_t floor) {
    k->rx_minrto = (IINT32)floor;
    if (k->rx_rto < k->rx_minrto) k->rx_rto = k->rx_minrto;
}

// Measure the oldest outstanding segment only when it leaves the send
// buffer. Copy timestamps before ikcp_input can free the segment. This
// covers cumulative ACKs as well as explicit ACKs without decoding headers.
int relay_input(ikcpcb *k, const char *data, long len, uint32_t now,
                uint32_t *sample) {
    k->current = now;
    uint32_t una = k->snd_una, delay = 0;
    if (sample && k->nsnd_buf) {
        const struct IKCPSEG *head = iqueue_entry(k->snd_buf.next, struct IKCPSEG, node);
        if (head->sn == una && head->xmit == 1) delay = now - head->ts;
    }
    int result = ikcp_input(k, data, len);
    if (!result && sample && k->snd_una != una) *sample = delay;
    return result;
}

uint32_t relay_acked(const ikcpcb *k) {
    return k->ackedlen;
}

struct relay_stats {
    uint32_t srtt_ms, rto_ms, span, window, waiting, out_of_order, timeout_retrans, min_rto_ms;
};

void relay_stats(const ikcpcb *k, struct relay_stats *out) {
    out->min_rto_ms = k->rx_minrto;
    out->srtt_ms = k->rx_srtt;
    out->rto_ms = k->rx_rto;
    out->span = k->snd_nxt - k->snd_una;
    out->window = k->snd_wnd < k->rmt_wnd ? k->snd_wnd : k->rmt_wnd;
    out->waiting = ikcp_waitsnd(k);
    out->out_of_order = k->nrcv_buf;
    out->timeout_retrans = k->xmit; /* excludes fast retransmits */
}
