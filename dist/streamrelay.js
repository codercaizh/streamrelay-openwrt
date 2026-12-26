'use strict';
'require view';
'require form';
'require rpc';
'require poll';
'require ui';
'require uci';

const call = (method, params) => rpc.declare({object:'streamrelay_srt', method:method, params:params || [], expect:{}});
const status = call('status'), saveKey = call('set_key',['hex']), keyAccess = call('key_access');
const roleLabel = (msg, fallback) => { const label = _(msg); return label === msg ? fallback : label; };
const fmt = (text, ...values) => { let i = 0; return text.replace(/%s/g, () => String(values[i++])); };
const logPatterns = [
	[/^probe failed (\S+) reason=dns$/u, a=>fmt(_("Connection to %s failed: the server address could not be resolved."),...a)],
	[/^probe failed (\S+) reason=no-reply$/u, a=>fmt(_("Connection to %s failed: no authenticated reply. Check the address, UDP port, firewall and shared key."),...a)],
	[/^probe restored (\S+)$/u, a=>fmt(_("Connection to %s restored."),...a)],
	[/^ready source (.+)(?: SRT)?(?: Rust)?$/u, a=>fmt(_("Server listening on %s"),...a)],
	[/^ready receiver (.+)(?: SRT)?(?: Rust)?$/u, a=>fmt(_("Client listening on %s"),...a)],
	[/^catalog channels=(\d+)$/u, a=>fmt(_("Playlist loaded: %s channels"),...a)],
	[/^start ([0-9a-f]+)$/u, a=>fmt(_("Stream started · %s"),...a)],
	[/^end ([0-9a-f]+) bytes=(\d+) reason=([-a-z]+)$/u, a=>fmt(_("Stream ended · %s · %s bytes · %s"),a[0],a[1],logEndReason(a[2]))],
	[/^playlist unavailable; keeping previous catalog$/u, a=>_("Playlist unavailable; keeping the previous catalog")],
	[/^authoritative DNS reconnect succeeded$/u, a=>_("Reconnected using authoritative DNS")],
	[/^Error: Address in use \(os error 98\)$/u, a=>_("Startup failed: the port is already in use")],
];
function logEndReason(code){
	return ({
		"replaced":_("replaced by another stream"),
		"ack-timeout":_("ACK timeout"),
		"heartbeat-timeout":_("heartbeat timeout"),
		"media-timeout":_("media timeout"),
		"upstream-ended":_("upstream ended"),
		"upstream-read-error":_("upstream read error"),
		"upstream-reader-ended":_("upstream reader ended"),
	})[code]??code;
}
function localizedLog(raw){
	return raw.split('\n').map(line=>{
		const marker=/^(.*?streamrelay(?:-srt)?(?:-launch)?\[\d+\]:\s*)/.exec(line);
		const detail=marker?line.slice(marker[0].length):line;
		for(const [pattern,render] of logPatterns){
			const match=pattern.exec(detail);
			if(match)return (marker?.[0]??'')+render(match.slice(1));
		}
		return line;
	}).join('\n');
}
function localTimestamp(ms) {
	const time=new Date(ms), pad=n=>String(n).padStart(2,'0');
	return time.getFullYear()+'-'+pad(time.getMonth()+1)+'-'+pad(time.getDate())+' '
		+pad(time.getHours())+':'+pad(time.getMinutes())+':'+pad(time.getSeconds());
}
const mib = n => typeof n==='number' && Number.isFinite(n) && n>=0 ? (n/1048576).toFixed(1) + ' MiB' : '—';
// Material styles the global header element as a fixed nav bar; use an ordinary block here.
const css = '.ik{--line:#c5cedb55;--accent:#27a496;--surface:#8396b315;max-width:1040px;margin:auto}.ik *{box-sizing:border-box}.ik-hero,.ik-kpi,.ik-fold{border:1px solid var(--line);border-radius:14px;background:var(--surface)}.ik-hero{padding:18px 20px;background:linear-gradient(120deg,#27a49625,transparent 80%);margin-bottom:12px}.ik-hero h2{border:0;padding:0;margin:7px 0;font-size:1.85rem}.ik-label{font-size:.82rem;font-weight:700;letter-spacing:.08em}.ik-sub{font-size:.9rem;line-height:1.5;margin:4px 0 10px}.ik-pill{font-size:.86rem;font-weight:650;border:1px solid var(--line);border-radius:20px;padding:4px 10px;display:inline-block}.ik-pill[hidden]{display:none}.ik-pill[data-live="true"]{border-color:var(--accent)}.ik-pill[aria-live][data-live="true"]{background:#27a49620}.ik-pill[aria-live][data-live="false"]{border-color:#d69e34;background:#d69e341a}.ik-bar{display:flex;flex-wrap:wrap;gap:8px;margin-top:12px}.ik-metrics{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,235px),1fr));gap:10px;margin-top:10px}.ik-metrics small{line-height:1.55}.ik-metrics strong{font-size:1.15rem;margin:3px 0}.ik-grid{display:grid;grid-template-columns:minmax(0,1fr);gap:10px}.ik-kpi{padding:12px;min-width:0}.ik-kpi strong{display:block;font-size:1.3rem;line-height:1.5;font-variant-numeric:tabular-nums;overflow-wrap:anywhere}.ik-kpi small{display:block}.ik-track{height:5px;background:var(--line);border-radius:6px;margin-top:7px;overflow:hidden}.ik-track span{display:block;height:100%;background:var(--accent);width:0}.ik-fold{margin:12px 0;padding:12px}.ik-fold summary{cursor:pointer;font-weight:650}.ik-fold pre{max-height:14em;overflow:auto;white-space:pre-wrap;margin:10px 0 0}.ik-chart{margin-top:10px;padding:3px 0 0;border-bottom:1px solid var(--line)}.ik-chart[hidden]{display:none}.ik-spark{display:block;width:100%;height:58px;color:var(--accent)}.ik-chart-cache .ik-spark{color:#7199e7}.ik-scale{display:flex;justify-content:space-between;gap:8px;font-size:.75rem;opacity:.8;margin-top:5px}.ik-hero,.ik-title{display:flex;align-items:center;flex-wrap:wrap;gap:10px}.ik-hero{justify-content:space-between;padding:13px 18px}.ik-hero h2{font-size:1.42rem;margin:0}.ik-hero .ik-sub{margin:4px 0 0}.ik-hero .ik-bar{margin:0}.ik-fold[open] summary{margin-bottom:8px}.ik-kpi small:empty{display:none}.ik-kpi strong{font-variant-numeric:tabular-nums}.ik-grid .ik-transport-status{display:flex;align-items:center;flex-wrap:wrap;gap:10px}.ik-grid .ik-transport-status strong{font-size:1rem}.ik-grid .ik-transport-status small{margin-left:auto}@media(min-width:720px){.ik-grid{grid-template-columns:repeat(2,minmax(0,1fr))}.ik-grid .ik-transport-status{grid-column:1/-1}.ik-grid .ik-kpi:nth-child(3){display:flex;flex-direction:column;justify-content:center}}@media(max-width:580px){.ik-hero{padding:14px}.ik-hero h2{font-size:1.55rem}}';
const layout = `
.ik .ik-grid .ik-transport-status{display:grid;grid-template-columns:auto 1fr;gap:4px 12px}
.ik .ik-grid .ik-transport-status small{grid-column:1/-1;margin:0;line-height:1.5;overflow-wrap:anywhere}
.ik .ik-summary{display:flex;align-items:center;gap:8px;list-style:none}
.ik .ik-summary::-webkit-details-marker{display:none}
.ik .ik-summary::before{content:"";width:7px;height:7px;border:solid currentColor;border-width:0 2px 2px 0;transform:rotate(-45deg);margin:0 3px;flex:none}
.ik [open]>.ik-summary::before{transform:rotate(45deg)}
.ik .ik-sync{margin-left:auto;font-size:.82rem;font-weight:500;line-height:1.5;overflow-wrap:anywhere}
.ik .ik-sync[data-state="invalid"]{color:#b65a13}
.ik .ik-params{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,210px),1fr));gap:6px 24px;border-top:1px solid var(--line);padding:12px 0 2px;font-size:.87rem;line-height:1.55}
.ik .ik-params>div{display:flex;justify-content:space-between;gap:8px;min-width:0;overflow-wrap:anywhere}
.ik [hidden]{display:none!important}.ik-log{max-height:20em;overflow:auto;white-space:pre-wrap;overflow-wrap:anywhere}.ik-dns:empty{display:none}
.ik .ik-grid[data-role=receiver] .ik-transport-status{grid-column:1/-1;display:flex;flex-direction:column;justify-content:center;align-items:center;text-align:center;gap:6px}
.ik .ik-reserve-chart{width:100%;min-width:0;padding-top:10px;margin-top:6px;border-top:1px solid var(--line);text-align:left}
.ik .ik-reserve-caption{display:flex;align-items:baseline;justify-content:space-between;flex-wrap:wrap;gap:4px 10px}
.ik .ik-reserve-value{font-size:.85rem;font-variant-numeric:tabular-nums}
.ik .ik-reserve-chart .ik-chart{border-bottom:0}
.ik .ik-hero{display:block}
.ik .ik-overview-facts{display:grid;gap:.1rem;margin-top:.55rem;font-size:.9rem;line-height:1.6}
.ik .ik-link-state{font-weight:700;white-space:nowrap}
.ik .ik-link-state[data-state=stopped],.ik .ik-link-state[data-state=failed]{color:#a8293b}
.ik .ik-link-state[data-state=disconnected]{color:#8b5710}
.ik .ik-link-state[data-state=connected]{color:#15734e}
@media(prefers-color-scheme:dark){.ik .ik-link-state[data-state=stopped],.ik .ik-link-state[data-state=failed]{color:#ffa5ad}.ik .ik-link-state[data-state=disconnected]{color:#ffcf79}.ik .ik-link-state[data-state=connected]{color:#71dbae}}
.ik .ik-service-toggle{display:flex;align-items:center;gap:.65rem;flex-wrap:wrap}
.ik .ik-service-state{font-size:.85rem;font-weight:650}
.ik .ik-service-state[data-state=running]{color:#15734e}
.ik .ik-service-state[data-state=stopped],.ik .ik-service-state[data-state=unknown]{color:#a8293b}
@media(prefers-color-scheme:dark){.ik .ik-service-state[data-state=running]{color:#71dbae}.ik .ik-service-state[data-state=stopped],.ik .ik-service-state[data-state=unknown]{color:#ffa5ad}}
.ik .ik-key-actions{display:flex;gap:8px;align-items:center;flex-wrap:wrap}
.ik .ik-params span{opacity:.8}
.ik .ik-params b{font-weight:550;font-variant-numeric:tabular-nums}
.ik .ik-params [hidden],.ik .ik-params[hidden]{display:none}
.ik .cbi-section>h3:first-child{padding-bottom:.5rem;margin-bottom:.4rem}.ik .cbi-section-descr{padding:0 0 .65rem;line-height:1.55;font-size:.85rem;color:inherit;opacity:.8;white-space:normal}
@media(min-width:720px){.ik .ik-grid .ik-transport-status{grid-template-columns:auto auto 1fr auto}.ik .ik-grid .ik-transport-status small{grid-column:auto;justify-self:end}}
`;
function kpi(title,value,sub,extra) {
	return E('div',{'class':'ik-kpi'},[ E('span',{'class':'ik-label'},title),value,sub ].concat(extra||[]));
}
function spark(name, cache, trackLow) {
	const ns='http://www.w3.org/2000/svg', svg=document.createElementNS(ns,'svg'), line=document.createElementNS(ns,'polyline');
	svg.setAttribute('viewBox','0 0 150 60'); svg.setAttribute('preserveAspectRatio','none');
	svg.setAttribute('class','ik-spark'); svg.setAttribute('aria-hidden','true');
	line.setAttribute('fill','none'); line.setAttribute('stroke','currentColor'); line.setAttribute('stroke-width','2'); line.setAttribute('vector-effect','non-scaling-stroke');
	const low=trackLow ? document.createElementNS(ns,'polyline') : null;
	if(low){
		low.setAttribute('fill','none'); low.setAttribute('stroke','currentColor');
		low.setAttribute('stroke-opacity','0.65'); low.setAttribute('stroke-dasharray','3 3');
		low.setAttribute('vector-effect','non-scaling-stroke');
		svg.appendChild(low);
	}
	svg.appendChild(line);
    const scale=E('span'), frame=E('div',{'class':'ik-chart'+(cache?' ik-chart-cache':''), role:'img','aria-label':name+_("About 60 seconds")},[
        svg, E('div',{'class':'ik-scale'},[E('span',{},_("About 60 seconds")),scale])
    ]);
    const draw=(series,minimum,unit,troughs=[])=>{
        if(!series.length){
            line.removeAttribute('points');
            low?.removeAttribute('points');
            scale.textContent='';
            return;
        }
        const max=Math.max(minimum,...series), step=150/29;
        const points=values=>values.map((value,i)=>((30-values.length+i)*step)+','+(58-55*value/max)).join(' ');
        line.setAttribute('points',points(series));
        low?.setAttribute('points',points(troughs));
        scale.textContent='0–'+Math.ceil(max)+' '+unit;
    };
    return {frame,draw,line};
}

return view.extend({
	load: function(){
		return Promise.all([
			status(),
			uci.load('streamrelay_srt').then(()=>keyAccess())
				.then(r=>({allowed:r?.allowed===true,hex:r?.allowed===true?r.hex:undefined}),()=>({allowed:false}))
		]);
	},
	render: function(values){
		const [data,keyAccess]=values;
		let savedHex=keyAccess.allowed&&typeof keyAccess.hex==='string'&&/^[0-9a-f]{64}$/.test(keyAccess.hex)?keyAccess.hex:'';
		let source=data.role==='source', selectedRole=null;
		const title=E('h2'), channel=E('small'), grid=E('section',{'class':'ik-grid'});
		const badge=E('span',{'class':'ik-service-state','role':'status','aria-live':'polite'}), rate=E('strong'), rateSub=E('small'),
			roleFact=E('span'), linkFact=E('span',{'class':'ik-link-state','role':'status','aria-live':'polite'}), heartbeatFact=E('span'), usageFact=E('span'),
			buf=E('strong'), bufSub=E('small'), fill=E('span'), health=E('strong'), hw=E('small'),
			log=E('pre',{'class':'ik-log'}), trend=spark(_("Net video throughput"),false), cacheTrend=spark(_("Application buffer"),true);
		let logNeedsScroll=true;
		const policy=E('span',{'class':'ik-sync'}), cards=[], dns=E('small',{'class':'ik-dns'});
		const reserveTrend=spark(_("Startup buffer"),true,true);
		const reserveValue=E('span',{'class':'ik-reserve-value'});
		const reserveChart=E('div',{'class':'ik-reserve-chart'},[
			E('div',{'class':'ik-reserve-caption'},[E('span',{'class':'ik-label'},_("Startup buffer")),reserveValue]),
			reserveTrend.frame
		]);
		reserveChart.hidden=true;
		reserveTrend.frame.setAttribute('title',_("Estimated from the program clock and HTTP delivery. The solid line shows the current value; the dashed line shows the lowest value over about 2 seconds."));
		const heading=E('summary',{'class':'ik-summary'},[E('span',{},_("Transport details")),policy]);
		const rows=[];
		function param(label){
			const value=E('b'), row=E('div',{},[E('span',{},label),value]);
			rows.push(row);
			return v=>{row.hidden=!v; value.textContent=v||'';};
		}
		const latency=param(_("Configured SRT latency")), uplink=param(_("SRT upload limit"));
		const params=E('div',{'class':'ik-params'},rows);
		const metricGrid=E('section',{'class':'ik-metrics','aria-label':_("Live stream monitoring")});
		const diagnostics=E('details',{'class':'ik-fold'},[heading,params,dns,metricGrid]);

		function metric(role,title,draw,extra) {
			const v=E('strong'), sub=E('small');
			cards.push({role,node:kpi(title,v,sub,extra),refresh:(t,a)=>{
				const pair=a?draw(a,t):['—',t?_("Waiting for playback"):_("No data")];
				v.textContent=pair[0];sub.textContent=pair[1];
			}});
		}
		const sampledNumber=v=>typeof v==='number' && Number.isFinite(v) && v>=0;
		const mb=v=>sampledNumber(v)?v.toFixed(2)+' Mbps':'—';
		const ms=v=>sampledNumber(v)?v+' ms':'—';
		const packets=v=>sampledNumber(v)?fmt(_("%s packets"),v):'—';
		const totalBytes=v=>sampledNumber(v)?fmt(_("Read this session: %s"),mib(v)):'';

		metric('source',_("Upstream read"),a=>[mb(a.ingress_mbps),totalBytes(a.ingress_bytes)]);
		metric('source',_("SRT acknowledged rate"),a=>[mb(a.acked_mbps),'']);
		metric('source',_("SRT retransmissions"),a=>[mib(a.retrans_bytes),_("Session total")]);
		metric('source',_("SRT send drops"),a=>[packets(a.send_drop_packets),'']);
		metric('receiver',_("SRT receive loss indications"),a=>[packets(a.recv_loss_packets),_("May include packets recovered later")]);
		metric('receiver',_("SRT receive drops"),a=>[packets(a.recv_drop_packets),'']);
		for (const role of ['source','receiver'])
			metric(role,_("SRT round-trip time"),a=>[ms(a.rtt_ms),'']);
		metric('receiver',_("Cumulative PCR lag"),a=>[a.pcr_lag_ms==null?_("Waiting for PCR"):ms(a.pcr_lag_ms),a.pcr_pid==null?_("No program clock"):fmt(_("PCR PID %s · Excludes player buffering"),a.pcr_pid)]);
		metric('receiver',_("Time since HTTP delivery"),a=>[ms(a.http_gap_ms),fmt(_("Longest gap this session: %s"),ms(a.peak_http_gap_ms))]);
		metric('receiver',_("Startup buffer"),(a,t)=>{
			if(a.startup_remaining_ms!=null)
				return [fmt(_("About %s until playback starts"),ms(a.startup_remaining_ms)),fmt(_("Buffered %s"),mib(a.startup_buffer_bytes||0))];
			const onset=a.startup_wait_ms ? fmt(_("Startup wait %s"),ms(a.startup_wait_ms)) :
				(t.prebuffer_ms ? fmt(_("Startup setting %s"),ms(t.prebuffer_ms)) : _("Startup buffer disabled"));
			return a.estimated_buffer_ms!=null
				? [fmt(_("%s remaining (estimated)"),ms(a.estimated_buffer_ms)),onset]
				: [_("Waiting for program clock"),onset];
		});
		let prev, points=[], cachePoints=[], reservePoints=[], reserveLows=[];
		const resetReserve=()=>{
			reservePoints=[]; reserveLows=[];
			reserveTrend.draw([],500,'ms');
			reserveChart.hidden=true;
		};
		const rateLabel=E('span',{'class':'ik-label'});
		const cacheCard=kpi(_("Application buffer"),buf,bufSub,[E('div',{'class':'ik-track'},[fill]),cacheTrend.frame]);
		const showRole=role=>{
			roleFact.textContent=fmt(_("Relay role: %s"),role==='source'?roleLabel("StreamRelay source role","Server"):roleLabel("StreamRelay receiver role","Client"));
		};
		const refresh=d=>{
			const role=d.role==='source'||d.role==='receiver'?d.role:grid.dataset.role || data.role;
			source=role==='source';
			grid.dataset.role=role;
			title.textContent=_("StreamRelay SRT");
			showRole(selectedRole??role);
			rateLabel.textContent=source?_("Video sent"):_("HTTP delivered");
			cacheCard.hidden=!source;
			hw.hidden=false;
			cards.forEach(c=>{ c.node.hidden=c.role!==role; });
			policy.textContent=''; params.hidden=true;
			const running=Number(d.pid)>0;
			badge.textContent=running?roleLabel("StreamRelay running","Running"):roleLabel("StreamRelay not started","Not started");
			badge.dataset.state=running?'running':'stopped';
			channel.textContent='';
			const logText=d.log?localizedLog(d.log):_("No runtime logs.");
			if(log.textContent!==logText){
				log.textContent=logText;
				logNeedsScroll=true;
			}
			if(logNeedsScroll&&log.clientHeight>0){
				log.scrollTop=log.scrollHeight;
				logNeedsScroll=false;
			}
			let t;
			try{t=JSON.parse(d.telemetry||'null');}catch(e){}
			const sampled=running && t?.transport==='srt' && Number(t.pid)===Number(d.pid) && Math.abs(Number(d.now)-t.ts)<=8;
			grid.hidden=!sampled;
			diagnostics.hidden=!sampled;
			const probe=sampled?t.probe:null;
			// Use the transport's freshness decision, not a historical "connected" value.
			const connected=!!(sampled && t.streaming) || probe?.state==='connected';
			const failed=!source&&(probe?.state==='failed'||(probe?.state==='connecting'&&probe.activity==='probe'&&probe.received===0&&probe.misses>0));
			linkFact.dataset.state=!running?'stopped':connected?'connected':failed?'failed':'disconnected';
			linkFact.textContent=
				!running?roleLabel("StreamRelay not started","Not started"):
					connected?roleLabel("StreamRelay connection up","Connected"):failed?_("Server connection failed"):roleLabel("StreamRelay connection down","Disconnected");
			linkFact.title=connected&&sampledNumber(probe?.rtt_ms) ? 'RTT '+probe.rtt_ms+' ms' : '';
			const heartbeat=probe && ('heartbeat_age_ms' in probe?probe.heartbeat_age_ms:probe.age_ms);
			const heartbeatTime=Number.isFinite(heartbeat)&&heartbeat>=0
				? localTimestamp(t.ts*1000-heartbeat):roleLabel("StreamRelay no heartbeat","None");
			heartbeatFact.textContent=fmt(_("Last heartbeat: %s"),heartbeatTime);
			const cpu=!running?'0%':sampled&&Number.isFinite(t.cpu_pct)?(t.cpu_pct===0?'0%':t.cpu_pct.toFixed(1)+'%'):'—';
			const rss=!running?'0MB':Number.isFinite(d.rss_kib)?(d.rss_kib===0?'0':(d.rss_kib*1024/1e6).toFixed(1))+'MB':'—';
			usageFact.textContent=fmt(_("CPU:%s · Memory:%s"),cpu,rss);
			badge.title=running&&!sampled?_("Waiting for live telemetry."):'';
			if(!sampled){
				dns.textContent='';cards.forEach(c=>c.refresh(null,null));
				rate.textContent='—'; rateSub.textContent=_("Waiting for sample"); buf.textContent='—';
				bufSub.textContent=_("No live sample"); health.textContent=d.pid?_("Running"):_("Offline");
				hw.textContent=''; fill.style.width='0'; trend.draw([],40,'Mbps'); cacheTrend.draw([],256,'KiB'); cacheTrend.frame.hidden=true; resetReserve(); prev=null; points=[]; cachePoints=[]; return;
			}
			const configuredLatency=t.srt_latency_ms;
			const uplinkReported=source && sampledNumber(t.wire_limit_mbps);
			latency(sampledNumber(configuredLatency)?ms(configuredLatency):'');
			uplink(uplinkReported ? (t.wire_limit_mbps===0?_("Automatic"):mb(t.wire_limit_mbps)) : '');
			params.hidden=!sampledNumber(configuredLatency) && !uplinkReported;
			policy.textContent='SRT';

			dns.textContent=!source && t.dns_queries ? fmt(_("Authority DNS queries %s · Successful reconnects %s"),t.dns_queries,t.dns_recoveries) : '';
			cards.forEach(c=>c.refresh(t,t.session));
			if(prev && (prev.pid!==t.pid || (prev.session||{}).id!==(t.session||{}).id || t.ts<prev.ts)){
				prev=null;points=[];cachePoints=[];trend.draw([],40,'Mbps');cacheTrend.draw([],256,'KiB');resetReserve();
			}
			const dt=prev ? t.ts-prev.ts : 0;
			if(dt>0 && sampledNumber(t.video_bytes) && sampledNumber(prev?.video_bytes)){
				const mbps=Math.max(0,t.video_bytes-prev.video_bytes)*8/dt/1e6;
				rate.textContent=mbps.toFixed(1)+' Mbps'; points.push(mbps);
				if(points.length>30)points.shift();
				trend.draw(points,40,'Mbps');
				const hasNativeRate=sampledNumber(t.wire_bytes)&&sampledNumber(prev?.wire_bytes)&&t.wire_bytes>=prev.wire_bytes;
				const wireRate=hasNativeRate?mb((t.wire_bytes-prev.wire_bytes)*8/dt/1e6):null;
				rateSub.textContent=wireRate ? fmt(source?_("SRT transport sent %s"):_("SRT transport received %s"),wireRate) : fmt(_("Total %s"),mib(t.video_bytes));
			} else if(!prev) {
				rate.textContent='—';rateSub.textContent=_("Collecting samples");
			}
			cacheTrend.frame.hidden=!t.capacity_mib;
            if(!t.capacity_mib){cachePoints=[];cacheTrend.draw([],256,'KiB');}
            else if(!prev || dt>0){
                cachePoints.push(Math.max(0,Number(t.queue_bytes)||0)/1024);
                if(cachePoints.length>30)cachePoints.shift();
                cacheTrend.draw(cachePoints,256,'KiB');
            }
			const a=t.session, last=prev?.session;
			if(last && last.transport_generation!==a?.transport_generation) resetReserve();
			if(source || a?.estimated_buffer_ms==null) {
				resetReserve();
			} else if(!prev || dt>0) {
				reservePoints.push(a.estimated_buffer_ms);
				reserveLows.push(a.estimated_buffer_low_ms ?? a.estimated_buffer_ms);
				if(reservePoints.length>30){ reservePoints.shift(); reserveLows.shift(); }
				reserveTrend.draw(reservePoints,Math.max(500,t.prebuffer_ms||0),'ms',reserveLows);
				reserveValue.textContent=fmt(_("Estimated remaining %s"),ms(a.estimated_buffer_ms));
				reserveChart.hidden=false;
			}
			if(!source && sampledNumber(t.session?.http_mbps)) {
				rate.textContent=mb(t.session.http_mbps);
				if(sampledNumber(t.session.http_bytes) && !rateSub.textContent)
					rateSub.textContent=fmt(_("Delivered %s"),mib(t.session.http_bytes));
			}
            if(!prev || dt>0)prev=t;
			buf.textContent=t.capacity_mib?mib(t.queue_bytes):_("Disabled");
			bufSub.textContent=t.capacity_mib?fmt(_("Limit %s MiB · Session peak %s"),t.capacity_mib,mib(t.peak_bytes)):_("Direct relay");
			fill.style.width=(t.capacity_mib?Math.min(100,t.queue_bytes/1048576/t.capacity_mib*100):0)+'%';
			health.textContent=t.streaming?_("Streaming"):_("Waiting for a player");
			channel.textContent=t.streaming?fmt(_("Current channel %s"),t.session?.channel||_("Unknown")):'';
			hw.textContent=sampledNumber(configuredLatency)?fmt(_("SRT · configured latency %s"),ms(configuredLatency)):'SRT';
		};

		const offline=()=>{
			refresh({});
			badge.textContent=_("Could not read status");
			badge.dataset.state='unknown';
			linkFact.textContent=_("Could not read status");
		};
		poll.add(()=>status().then(refresh,offline),2);

		const m=new form.Map('streamrelay_srt');
		const s=m.section(form.NamedSection,'main','relay',_("Settings"));
		const settingsTitle=value=>value==='source'?_("Source settings"):_("Receiver settings");
		s.tab('link',settingsTitle(source?'source':'receiver'));
		s.tab('advanced',_("Advanced settings"));
		s.tab('log',_("Runtime log"));


		const enabled=s.taboption('link',form.Flag,'enabled',_('Enable service'));
		enabled.default=enabled.disabled;
		enabled.rmempty=false;
		const renderEnabled=enabled.renderWidget.bind(enabled);
		enabled.renderWidget=(id,index,value)=>E('div',{'class':'ik-service-toggle'},[
			renderEnabled(id,index,value),badge
		]);

		const role=s.taboption('link',form.ListValue,'role',_("Role"));
		role.value('receiver',roleLabel("StreamRelay receiver role","Receiver"));
		role.value('source',roleLabel("StreamRelay source role","Source"));
		role.default=source?'source':'receiver';
		role.rmempty=false;
		role.onchange=(event,id,value)=>{
			selectedRole=value;
			showRole(selectedRole);
			const title=settingsTitle(value);
			s.tabs.link.title=title;
			m.root.querySelector('div[data-tab="link"]')?.setAttribute('data-tab-title',title);
			const tab=m.root.querySelector('li[data-tab="link"] a');
			if(tab)tab.textContent=title;
		};

		function retain(option, mode){
			option.depends('role',mode);
			option.retain=true;
			return option;
		}
		function number(tab,name,title,def,min,max,desc,mode='source'){
			const o=s.taboption(tab,form.Value,name,title,desc);
			if(mode)retain(o,mode);
			o.default=String(def);o.datatype='range('+min+','+max+')';o.rmempty=false;
			return o;
		}

		const host=retain(s.taboption('link',form.Value,'remote_host',_("Source address"),_("Accepts a hostname, IPv4 or IPv6.")),'receiver');
		host.datatype='or(hostname,ip4addr("nomask"),ip6addr("nomask"))';
		host.placeholder='relay.example.org';host.rmempty=false;
		number('link','remote_port',_("Source SRT port"),22100,1,65535,undefined,'receiver');
		number('link','source_port',_("UDP listen port"),22100,1,65535);

		const key=s.taboption('link',form.Value,'shared_key',_("Shared key"),
			keyAccess.allowed?_('The saved key is shown to administrators. Use the same key on both routers. Changes take effect after saving and applying.'):_("This account cannot manage the shared key."));
		key.readonly=!keyAccess.allowed;
		key.password=false;
		key.rmempty=true;
		key.placeholder=_("64 hexadecimal characters");
		key.cfgvalue=()=>savedHex;
		key.validate=(id,v)=>!keyAccess.allowed||!v||/^[0-9a-f]{64}$/i.test(v.trim())||
			_("The key must contain exactly 64 hexadecimal characters.");
		const renderKey=key.renderWidget.bind(key);
		key.renderWidget=(id,index,value)=>{
			const input=renderKey(id,index,value);
			const textfield=input.querySelector?.('input[type="text"]');
			textfield?.setAttribute('autocomplete','off');
			textfield?.setAttribute('spellcheck','false');
			textfield?.setAttribute('autocapitalize','off');
			if(!keyAccess.allowed)return input;
			const generate=()=>{
				try {
					const widget=key.getUIElement(id);
					if(!widget || !globalThis.crypto?.getRandomValues)throw Error();
					const random=globalThis.crypto.getRandomValues(new Uint8Array(32));
					const hex=Array.from(random,b=>b.toString(16).padStart(2,'0')).join('');
					widget.setValue(hex);
				} catch(e) {
					ui.addNotification(null,E('p',{},_("Could not generate a key securely in this browser. Enter a key manually.")));
				}
			};
			return E('div',{'class':'ik-key-actions'},[input,
				E('button',{class:'btn cbi-button',type:'button',click:ui.createHandlerFn(this,generate)},_("Generate random key"))]);
		};
		key.write=key.remove=()=>{};
		const originalReset=m.reset.bind(m);
		m.reset=function(){
			return Promise.resolve(originalReset()).then(result=>{
				const value=m.data.get('streamrelay_srt','main','role');
				selectedRole=value==='source'||value==='receiver'?value:null;
				showRole(selectedRole??grid.dataset.role);
				return result;
			});
		};
		const originalSave=m.save.bind(m);
		m.save=function(cb,silent){
			const draft=keyAccess.allowed ? (key.formvalue('main')||'').trim().toLowerCase() : '';
			const hex=draft===savedHex?'':draft;
			return originalSave(async()=>{
				if(cb)await cb();

				if(!hex)return;
				const r=await saveKey(hex);
				if(!r.accepted || !/^[a-z0-9]{6}$/i.test(r.slot))throw Error(_("The key was not saved."));
				m.data.set('streamrelay_srt','main','key_slot',r.slot);
			},silent).then(result=>{
				if(!hex)return result;
				savedHex=hex;
				return m.reset();
			});
		};

		number('link','http_port',_("Local HTTP port"),55142,1,65535,undefined,'receiver');
		number('link','receive_mib',_("Receive buffer limit (MiB)"),0,0,64,_("0 relays directly."),'receiver');
		number('link','prebuffer_ms',_("Startup delay (ms)"),500,0,5000,_("0 disables it."),'receiver');

		const origin=retain(s.taboption('link',form.Value,'source_playlist',_("Upstream M3U URL")),'source');
		origin.placeholder='http://127.0.0.1:8080/playlist.m3u';origin.rmempty=false;
		origin.validate=(id,v)=>/^https?:\/\/[^\s]+$/i.test(v)?true:_("Enter a full HTTP(S) URL.");
		number('advanced','srt_latency_ms',_("SRT latency (ms)"),300,20,8000,
			_("Higher latency allows more time for retransmission but delays playback."),null);
		number('advanced','wire_mbps',_("SRT upload limit (Mbps)"),0,0,65535,
			_("0 leaves bandwidth control to SRT."),'source');

		const epg=retain(s.taboption('advanced',form.Value,'epg_url',_("XMLTV URL (optional)")),'source');
		epg.validate=(id,v)=>!v||/^https?:\/\/[^\s]+$/i.test(v)?true:_("Enter a full HTTP(S) URL.");
		number('advanced','buffer_mib',_("Send buffer limit (MiB)"),32,1,512);
		const logs=s.taboption('log',form.DummyValue,'runtime_log');
		logs.renderWidget=()=>log;

		const transport=kpi(_("Transport status"),health,hw,[channel,reserveChart]);
		transport.setAttribute('class','ik-kpi ik-transport-status');
		grid.appendChild(transport);
		grid.appendChild(E('div',{'class':'ik-kpi'},[rateLabel,rate,rateSub,trend.frame]));
		grid.appendChild(cacheCard);
		cards.forEach(c=>metricGrid.appendChild(c.node));
		refresh(data);
		return m.render().then(node=>E('div',{'class':'ik'},[
			E('style',{},css+layout), E('div',{'class':'ik-hero',role:'region','aria-label':_("StreamRelay SRT overview")},[
				title,E('div',{'class':'ik-overview-facts'},[E('div',{},[roleFact,' · ',linkFact]),heartbeatFact,usageFact])
			]),
			grid,
			diagnostics,
			node
		]));
	}
});
