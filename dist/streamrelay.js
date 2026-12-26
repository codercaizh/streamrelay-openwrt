'use strict';
'require view';
'require form';
'require rpc';
'require poll';
'require ui';
'require uci';

const call = (method, params) => rpc.declare({object:'streamrelay', method:method, params:params || [], expect:{}});
const status = call('status'), saveKey = call('set_key',['hex']), keyAccess = call('key_access'), requestRetune = call('retune');
const roleLabel = (msg, fallback) => { const label = _(msg); return label === msg ? fallback : label; };
const fmt = (text, ...values) => { let i = 0; return text.replace(/%s/g, () => String(values[i++])); };
const logPatterns = [
	[/^tune \u7b49\u5f85\u5ba2\u6237\u7aef\u8fde\u63a5\uff0c\u5f53\u524d\u6700\u5927\u4e0a\u884c\u901f\u5ea6 (\d+) Mbps$/u, a=>fmt(_("Waiting for client · maximum upload speed %s Mbps"),...a)],
	[/^tune \u81ea\u52a8\u534f\u5546\u5df2\u5173\u95ed\uff0c\u5f53\u524d\u6700\u5927\u4e0a\u884c\u901f\u5ea6 (\d+) Mbps$/u, a=>fmt(_("Automatic tuning disabled · maximum upload speed %s Mbps"),...a)],
	[/^tune manual request queued$/u, ()=>_("Retune requested; current settings are retained while waiting.")],
	[/^probe failed (\S+) reason=dns$/u, a=>fmt(_("Connection to %s failed: the server address could not be resolved."),...a)],
	[/^probe failed (\S+) reason=no-reply$/u, a=>fmt(_("Connection to %s failed: no authenticated reply. Check the address, UDP port, firewall and shared key."),...a)],
	[/^probe restored (\S+)$/u, a=>fmt(_("Connection to %s restored."),...a)],
	[/^ready source (.+) Rust$/u, a=>fmt(_("Server listening on %s"),...a)],
	[/^ready receiver (.+) Rust$/u, a=>fmt(_("Client listening on %s"),...a)],
	[/^catalog channels=(\d+)$/u, a=>fmt(_("Playlist loaded: %s channels"),...a)],
	[/^start ([0-9a-f]+)$/u, a=>fmt(_("Stream started · %s"),...a)],
	[/^end ([0-9a-f]+) bytes=(\d+) reason=([-a-z]+)$/u, a=>fmt(_("Stream ended · %s · %s bytes · %s"),a[0],a[1],logEndReason(a[2]))],
	[/^playlist unavailable; keeping previous catalog$/u, a=>_("Playlist unavailable; keeping the previous catalog")],
	[/^authoritative DNS reconnect succeeded$/u, a=>_("Reconnected using authoritative DNS")],
	[/^Error: Address in use \(os error 98\)$/u, a=>_("Startup failed: the port is already in use")],
	[/^tune \u534f\u5546\u8d85\u65f6，\u7ee7\u7eed\u4f7f\u7528\u539f\u53c2\u6570$/u, a=>_("Tuning timed out; retaining the previous settings")],
	[/^tune \u534f\u5546\u672a\u53d6\u5f97\u6709\u6548\u7ed3\u679c，\u7ee7\u7eed\u4f7f\u7528\u539f\u53c2\u6570$/u, a=>_("Tuning gave no valid result; retaining the previous settings")],
	[/^tune KCP \u5f00\u59cb (\d+) MB \u4e0a\u884c\u6d4b\u901f$/u, a=>fmt(_("Testing upload speed with %s MB"),...a)],
	[/^tune KCP \u91c7\u7528 (\d+) MB \u6d4b\u901f\u7ed3\u679c ([\d.]+) Mbps · \u52a0 (\d+)% · \u6700\u5927\u4e0a\u884c\u901f\u5ea6 (\d+) Mbps$/u, a=>fmt(_("Using the %s MB result · delivered %s Mbps · plus %s% · maximum upload speed %s Mbps"),...a)],
	[/^tune KCP \u91c7\u7528 (\d+) MB \u6d4b\u901f\u7ed3\u679c ([\d.]+) Mbps · \u6700\u5927\u4e0a\u884c\u901f\u5ea6 (\d+) Mbps$/u, a=>fmt(_("Using the %s MB result · delivered %s Mbps · maximum upload speed %s Mbps"),...a)],
	[/^tune KCP \u53c2\u6570\u5df2\u9009\u5b9a，\u5f00\u59cb (\d+) \u8f6e\u56fa\u5b9a\u53c2\u6570\u6d4b\u901f$/u, a=>fmt(_("KCP parameters selected · running %s upload speed trials"),...a)],
	[/^tune KCP \u6d4b\u901f\u5cf0\u503c ([\d.]+) Mbps · \u52a0 10% · \u6700\u5927\u4e0a\u884c\u901f\u5ea6 (\d+) Mbps$/u, a=>fmt(_("Peak delivery %s Mbps · plus 10% · maximum upload speed %s Mbps"),...a)],
	[/^tune KCP \u6837\u672c\u4e0d\u8db3，\u7ee7\u7eed\u4f7f\u7528\u539f\u53c2\u6570$/u, a=>_("Too few KCP samples; retaining the previous settings")],
	[/^tune KCP \u7b2c (\d+) \/ (\d+) \u8f6e\u672a\u5b8c\u6210$/u, a=>fmt(_("KCP round %s / %s did not complete"),...a)],
	[/^tune KCP \u7b2c (\d+) \/ (\d+) \u8f6e\u5b8c\u6210 · \u4ea4\u4ed8 ([\d.]+) Mbps · RTT (\d+) ms · \u6700\u5927 ACK \u95f4\u9694 (\d+) ms$/u, a=>fmt(_("KCP round %s / %s complete · delivered %s Mbps · RTT %s ms · longest ACK gap %s ms"),...a)],
	[/^tune KCP \u7b2c (\d+) \/ (\d+) \u8f6e\u5f00\u59cb · MTU (\d+) · \u7a97\u53e3 (\d+\/\d+) · RTO (\d+) ms · FEC (\d+\+\d+)$/u, a=>fmt(_("KCP round %s / %s started · MTU %s · windows %s · RTO %s ms · FEC %s"),...a)],
	[/^tune KCP \u534f\u5546\u5b8c\u6210 · MTU (\d+) · \u7a97\u53e3 (\d+\/\d+) · RTO (\d+) ms · FEC (\d+\+\d+)$/u, a=>fmt(_("KCP tuning complete · MTU %s · windows %s · RTO %s ms · FEC %s"),...a)],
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
function negotiationLog(detail){
	try {
		const x=JSON.parse(detail), d=x.detail||{};
		const yes=value=>value?_("On"):_("Off");
		const settings=p=>fmt(_("MTU %s · send/receive windows %s/%s · interval %s ms · fast resend %s · min RTO %s ms · FEC %s+%s · low latency %s · congestion window %s"),
			p.mtu,p.sndwnd,p.rcvwnd,p.interval_ms,p.resend,p.min_rto_ms,p.fec_data,p.fec_parity,yes(p.nodelay),yes(!p.nocwnd));
		const outcome=ok=>ok?_("Probe completed"):_("Probe did not complete");
		switch(x.event){
			case 'client-policy-initial':return fmt(_("Initial client transport synchronized: %s"),settings(d));
			case 'client-policy-changed':return fmt(_("New server transport settings received; applies to new streams: %s"),settings(d));
			case 'client-live-policy':return fmt(_("Live stream using client transport: %s"),settings(d));
			case 'client-policy-invalid':return _("Received invalid transport settings; retaining the last accepted settings.");
			case 'server-policy-loaded':return fmt(_("Server transport settings loaded: %s"),settings(d));
			case 'server-policy-changed':return fmt(_("Server transport settings changed; applies to new streams: %s"),settings(d));
			case 'server-policy-invalid':return _("Server transport settings are invalid; retaining the previous settings.");
			case 'server-auto-start':return d.manual?_("Server started administrator-requested retuning."):_("Server started automatic tuning.");
			case 'server-auto-fallback':return d.reason==='timeout'?_("Server tuning timed out; previous settings retained."):_("Server tuning had insufficient samples; previous settings retained.");
			case 'server-auto-speed-start':return _("KCP parameters selected · starting upload speed test");
			case 'server-auto-complete':return fmt(_("Server tuning completed · maximum upload speed %s Mbps · %s"),d.wire_mbps??'—',settings(d.policy));
			case 'client-auto-start':return _("Client started the probes requested by the server.");
			case 'client-auto-kcp':return fmt(_("Client KCP probe · %s bytes · %s · %s"),d.bytes,outcome(d.ok),settings(d.policy));
			case 'client-auto-finish':return _("Server ended the probe exchange; the client will check the selected settings.");
			case 'client-auto-interrupted':return _("Client probe exchange interrupted; current settings remain in use.");
		}
	} catch(e) {}
	return null;
}
function localizedLog(raw){
	return raw.split('\n').map(line=>{
		const marker=/^(.*?streamrelay(?:-launch)?\[\d+\]:\s*)/.exec(line);
		const detail=marker?line.slice(marker[0].length):line;
		if(detail.startsWith('negotiation ')){
			const event=negotiationLog(detail.slice(12));
			if(event)return (marker?.[0]??'')+event;
		}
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
const mib = n => (n/1048576).toFixed(1) + ' MiB';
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
.ik .ik-tune-control{min-width:0;display:flex;align-items:center;gap:.45rem;flex-wrap:wrap}
.ik .ik-tune-control .ik-tune-status{order:2;flex-basis:100%}
.ik .ik-tune-status{display:block;color:#65717d;line-height:1.5;margin:6px 0 0;overflow-wrap:anywhere}
.ik .cbi-value-field input.ik-tune-locked:disabled{width:min(100%,32em);min-height:2.15em;padding:.35em .65em;border:1px solid #89919c85;border-radius:5px;background:#8898a325;color:inherit;-webkit-text-fill-color:currentColor;opacity:.75;cursor:not-allowed;box-shadow:none}
.ik .ik-tune-group{min-width:0;margin:.75rem .85rem 1.1rem;padding:.25rem 0 .65rem;border:1px solid #8396b380;border-radius:10px;background:var(--surface)}
.ik .ik-tune-group.hidden{display:none}
.ik .ik-tune-group legend{width:auto;margin:0 .8rem;padding:0 .45rem;border:0;font-size:.94rem;font-weight:650;background:none;color:inherit}
@media(prefers-color-scheme:dark){.ik .ik-tune-status{color:#aab6c4}}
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
			uci.load('streamrelay').then(()=>keyAccess())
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
		const mtu=param('MTU'), fec=param('FEC'), windowSize=param(_("Source windows")), revision=param(_("Configuration revision")), active=param(_("Live revision"));
		const params=E('div',{'class':'ik-params'},rows);
		const metricGrid=E('section',{'class':'ik-metrics','aria-label':_("Live stream monitoring")});
		const diagnostics=E('details',{'class':'ik-fold'},[heading,params,dns,metricGrid]);
		const tuneLabel=E('small',{'class':'ik-tune-status',role:'status','aria-live':'polite'});
		const retuneButton=E('button',{'class':'btn cbi-button',type:'button',disabled:true},_("Retune"));
		let tuneChecked=false, retuneSending=false, retuneUntil=0;
		const policyFields=new Map(), manualDrafts=new Map();
		let tuning, effectiveWire, livePid=Number(data.pid)||0, pendingTunePid=null, autoWasOn=false;
		const displayValue=value=>typeof value==='boolean'?(value?_("On"):_("Off")):String(value);
		const configValue=value=>typeof value==='boolean'?(value?'1':'0'):String(value);
		const originalValue=(name,id='main')=>{
			const value=manualDrafts.get(name) ?? m.data.get('streamrelay',id,name);
			return value===''?undefined:value;
		};
		function manualValue(field,statusName,id) {
			const original=originalValue(field.option,id);
			if(original!=null)return original;
			const latest=tuning?.latest;
			if(!latest || latest[statusName]==null)return field.default;
			if(statusName==='fec_data'||statusName==='fec_parity'){
				const data=Number(originalValue('fec_data',id)??latest.fec_data);
				const parity=Number(originalValue('fec_parity',id)??latest.fec_parity);
				if(!validFec(data,parity))return field.default;
			}
			return configValue(latest[statusName]);
		}
		function validFec(data,parity){
			return (data===0 && parity===0)||(data>=2 && data<=64 && parity>=1 && parity<=16);
		}
		function showTuning() {
			const backendState=tuning?.state;
			if(backendState==='queued'||backendState==='testing')retuneUntil=0;
			const optimistic=retuneSending||Date.now()<retuneUntil;
			const state=pendingTunePid!==null ? undefined : optimistic&&backendState!=='testing' ? 'queued' : backendState;
			retuneButton.hidden=!tuneChecked||!keyAccess.allowed;
			retuneButton.disabled=!tuning?.retune_supported||pendingTunePid!==null||
				optimistic||tuning?.retune_pending===true||!['ready','fallback','waiting'].includes(state);
			retuneButton.textContent=state==='testing'?_("Tuning"):state==='queued'?_("Pending tuning"):_("Retune");
			retuneButton.setAttribute('aria-busy',state==='queued'||state==='testing'?'true':'false');
			const descriptions={
				queued:_("Retune queued · waiting for idle playback and receiver"),
				waiting:_("Pending tuning · waiting for receiver"),
				testing:fmt(tuning?.stage==='speed'?_("Upload speed testing · %s / %s rounds completed"):_("KCP tuning · %s / %s rounds completed"), tuning?.completed??0, tuning?.total??0),
				ready:tuning?.wire_tested
					? fmt(_("KCP tuning complete · measured delivery %s Mbps"),tuning.delivery_mbps??tuning.peak_delivery_mbps??effectiveWire??'—')
					: _("Existing KCP settings retained"),
				fallback:_("Too few samples; retaining the previous settings")
			};
			tuneLabel.textContent=descriptions[state]||_("Pending tuning");
			for(const {field,statusName,input} of policyFields.values()) {
				if(!input)continue;
				if(state==='testing'||state==='queued'){
					input.value=state==='testing'?_("Tuning"):_("Pending tuning");
					continue;
				}
				const original=originalValue(field.option);
				const latest=tuning?.latest?.[statusName];
				const agreed=(state==='ready'||state==='fallback') && latest!=null;
				let text=agreed ? displayValue(latest) : state==='fallback'?_("Tuning failed"):_("Pending tuning");
				if(statusName==='wire_mbps' && effectiveWire!=null && (state==='ready'||state==='fallback'))
					text=tuning.wire_tested===true ? String(effectiveWire) : fmt(_("Using %s (no new result)"), effectiveWire);
				const originalText=typeof latest==='boolean'||field.enabled!=null
					? displayValue(original===field.enabled||original===true) : String(original);
				input.value=original==null ? text : fmt(_("%s (configured: %s)"), text, originalText);
			}
		}

		function metric(role,title,draw,extra) {
			const v=E('strong'), sub=E('small');
			cards.push({role,node:kpi(title,v,sub,extra),refresh:(t,a)=>{
				const pair=a?draw(a,t):['—',t?_("Waiting for playback"):_("No data")];
				v.textContent=pair[0];sub.textContent=pair[1];
			}});
		}
		const mb=v=>v==null?_("Sampling"):Number(v).toFixed(2)+' Mbps';
		const ms=v=>v==null?'—':v+' ms';

		metric('source',_("Upstream read"),a=>[mb(a.ingress_mbps),fmt(_("Read this session: %s"),mib(a.ingress_bytes))]);
		metric('source',_("Smoothed RTT / current RTO"),(a,t)=>[a.rto_ms?ms(a.srtt_ms)+' / '+ms(a.rto_ms):_("Sampling"),fmt(_("Minimum RTO %s · Update interval %s"),ms(t.min_rto_ms),ms(t.interval_ms))]);
		metric('source',_("KCP retransmission throughput"),a=>[mb(a.retrans_mbps),fmt(_("Session total: %s, including KCP headers"),mib(a.retrans_bytes))]);
		metric('source',_("Fast / timeout retransmissions"),(a,t)=>[fmt(_("%s / %s retransmissions"),a.fast_retrans,a.timeout_retrans),fmt(_("Session total · Fast retransmit threshold %s"),t.resend)]);
		metric('source',_("Send window use"),(a,t)=>[a.window_pct==null?_("Window disabled"):a.window_pct+'%',fmt(_("In use: %s / %s segments · Configured: %s · Peak: %s"),a.window_span,a.window_limit,t.sndwnd,a.peak_span)]);
		metric('source',_("Session UDP sent"),a=>[a.udp_sent==null?'—':fmt(_("%s packets"),a.udp_sent),fmt(_("Local send failures: %s packets"),a.udp_send_errors||0)]);
		metric('source',_("Maximum upload speed / KCP delivery"), (a,t)=>[t.wire_limit_mbps? t.wire_limit_mbps+' Mbps / '+mb(a.acked_mbps):'—', t.adaptive_wire?_("Adaptive"):_("Fixed")]);
		metric('source',_("Oldest unacknowledged segment"),a=>[ms(a.oldest_ms),fmt(_("Peak %s · Queued or unacknowledged: %s segments"),ms(a.peak_oldest_ms),a.pending)]);

		metric('receiver',_("Cumulative PCR lag"),a=>[a.pcr_lag_ms==null?_("Waiting for PCR"):ms(a.pcr_lag_ms),a.pcr_pid==null?_("No program clock"):fmt(_("PCR PID %s · Excludes player buffering"),a.pcr_pid)]);
		metric('receiver',_("Time since HTTP delivery"),a=>[ms(a.http_gap_ms),fmt(_("Longest gap this session: %s"),ms(a.peak_http_gap_ms))]);
		metric('receiver',_("Session UDP received"),a=>[a.udp_received==null?'—':fmt(_("%s packets"),a.udp_received),fmt(_("Session %s"),a.conversation??'—')]);
		metric('receiver',_("Startup buffer"),(a,t)=>{
			if(a.startup_remaining_ms!=null)
				return [fmt(_("About %s until playback starts"),ms(a.startup_remaining_ms)),fmt(_("Buffered %s"),mib(a.startup_buffer_bytes||0))];
			const onset=a.startup_wait_ms ? fmt(_("Startup wait %s"),ms(a.startup_wait_ms)) :
				(t.prebuffer_ms ? fmt(_("Startup setting %s"),ms(t.prebuffer_ms)) : _("Startup buffer disabled"));
			return a.estimated_buffer_ms!=null
				? [fmt(_("%s remaining (estimated)"),ms(a.estimated_buffer_ms)),onset]
				: [_("Waiting for program clock"),onset];
		});
		metric('receiver',_("Out-of-order segments awaiting delivery"),(a,t)=>[fmt(_("%s segments"),a.out_of_order),fmt(_("Sampled peak %s · Receive window %s"),a.peak_out_of_order,t.rcvwnd)]);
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
			title.textContent=_("StreamRelay");
			showRole(selectedRole??role);
			rateLabel.textContent=source?_("Video sent"):_("HTTP delivered");
			cacheCard.hidden=!source;
			hw.hidden=!source;
			cards.forEach(c=>{ c.node.hidden=c.role!==role; });
			policy.textContent=''; params.hidden=true;
			const running=Number(d.pid)>0;
			livePid=running?Number(d.pid):0;
			// The applied UCI config causes procd to replace the process.
			if(livePid && livePid!==pendingTunePid)pendingTunePid=null;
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
			const sampled=running && t && Number(t.pid)===Number(d.pid) && Math.abs(Number(d.now)-t.ts)<=8;
			grid.hidden=!sampled;
			diagnostics.hidden=!sampled;
			tuning=sampled?t.tune:null;
			effectiveWire=sampled?t.wire_limit_mbps:null;
			showTuning();
			const probe=sampled?t.probe:null;
			// Use the transport's freshness decision, not a historical "connected" value.
			const connected=probe?.state==='connected';
			const failed=!source&&(probe?.state==='failed'||(probe?.state==='connecting'&&probe.activity==='probe'&&probe.received===0&&probe.misses>0));
			linkFact.dataset.state=!running?'stopped':connected?'connected':failed?'failed':'disconnected';
			linkFact.textContent=
				!running?roleLabel("StreamRelay not started","Not started"):
					connected?roleLabel("StreamRelay connection up","Connected"):failed?_("Server connection failed"):roleLabel("StreamRelay connection down","Disconnected");
			linkFact.title=connected&&probe.rtt_ms!=null ? 'RTT '+probe.rtt_ms+' ms' : '';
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
			if(t.policy){
                const x=t.policy, v=x.configured;
                const labels={waiting:_("Waiting to sync"),synced:source?_("Ready"):_("Synchronized"),next:_("Applies to new sessions"),invalid:_("Invalid configuration")};
                policy.dataset.state=x.state;
                policy.textContent='KCP '+(labels[x.state]||_("Unknown"));
                if(v){
                    params.hidden=false;
                    mtu(String(v.mtu)); fec(v.fec_data+'+'+v.fec_parity);
                    windowSize(v.sndwnd+' / '+v.rcvwnd); revision(v.revision);
                    active(x.active && x.active.revision!==v.revision ? x.active.revision : '');
                }
            }

			dns.textContent=!source && t.dns_queries ? fmt(_("Authority DNS queries %s · Successful reconnects %s"),t.dns_queries,t.dns_recoveries) : '';
			cards.forEach(c=>c.refresh(t,t.session));
			if(prev && (prev.pid!==t.pid || (prev.session||{}).id!==(t.session||{}).id || t.ts<prev.ts)){
				prev=null;points=[];cachePoints=[];trend.draw([],40,'Mbps');cacheTrend.draw([],256,'KiB');resetReserve();
			}
			const dt=prev ? t.ts-prev.ts : 0;
			if(dt>0){
				const mbps=(t.video_bytes-prev.video_bytes)*8/dt/1e6;
				rate.textContent=mbps.toFixed(1)+' Mbps'; points.push(mbps);
				if(points.length>30)points.shift();
				trend.draw(points,40,'Mbps');
				rateSub.textContent=source ? fmt(_("Actual upload %s Mbps · Send failures %s"),((t.wire_bytes-prev.wire_bytes)*8/dt/1e6).toFixed(1),t.wire_drops) : fmt(_("Total %s"),mib(t.video_bytes));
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
			if(!source && t.session && t.session.http_mbps!=null) {
				rate.textContent=mb(t.session.http_mbps);
				rateSub.textContent=fmt(_("Delivered %s"),mib(t.session.http_bytes));
			}
            if(!prev || dt>0)prev=t;
			buf.textContent=t.capacity_mib?mib(t.queue_bytes):_("Disabled");
			bufSub.textContent=t.capacity_mib?fmt(_("Limit %s MiB · Session peak %s"),t.capacity_mib,mib(t.peak_bytes)):_("Direct relay");
			fill.style.width=(t.capacity_mib?Math.min(100,t.queue_bytes/1048576/t.capacity_mib*100):0)+'%';
			health.textContent=t.streaming?_("Streaming"):_("Waiting for a player");
			channel.textContent=t.streaming?fmt(_("Current channel %s"),t.session?.channel||_("Unknown")):'';
			hw.textContent='AES-'+(t.aes_bits===128?'128':'256')+'-GCM · '+({armv8_aes_pmull:'ARMv8 AES/PMULL',aesni_pclmul:'AES-NI',software_or_unverified:_("Hardware acceleration not confirmed")}[t.crypto]||_("Not confirmed"));
		};

		const offline=()=>{
			refresh({});
			badge.textContent=_("Could not read status");
			badge.dataset.state='unknown';
			linkFact.textContent=_("Could not read status");
		};
		poll.add(()=>status().then(refresh,offline),2);

		const m=new form.Map('streamrelay');
		const s=m.section(form.NamedSection,'main','relay',_("Settings"));
		const settingsTitle=value=>value==='source'?_("Source settings"):_("Receiver settings");
		s.tab('link',settingsTitle(source?'source':'receiver'));
		s.tab('kcp',_("Advanced settings"));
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
		number('link','remote_port',_("Source KCP port"),2100,1,65535,undefined,'receiver');
		number('link','source_port',_("UDP listen port"),2100,1,65535);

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
			manualDrafts.clear();
			return Promise.resolve(originalReset()).then(result=>{
				const value=m.data.get('streamrelay','main','role');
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
				if(role.formvalue('main')==='source'){
					for(const [name,value] of manualDrafts){
						if(policyFields.get(name).field.isValid('main'))
							m.data.set('streamrelay','main',name,value);
					}
				}
				if(!hex)return;
				const r=await saveKey(hex);
				if(!r.accepted || !/^[a-z0-9]{6}$/i.test(r.slot))throw Error(_("The key was not saved."));
				m.data.set('streamrelay','main','key_slot',r.slot);
			},silent).then(result=>{
				manualDrafts.clear();
				if(!hex)return result;
				savedHex=hex;
				return m.reset();
			});
		};

		number('link','http_port',_("Local HTTP port"),5142,1,65535,undefined,'receiver');
		number('link','receive_mib',_("Receive buffer limit (MiB)"),0,0,64,_("0 relays directly."),'receiver');
		number('link','prebuffer_ms',_("Startup delay (ms)"),500,0,5000,_("0 disables it."),'receiver');

		const origin=retain(s.taboption('link',form.Value,'source_playlist',_("Upstream M3U URL")),'source');
		origin.placeholder='http://127.0.0.1:8080/playlist.m3u';origin.rmempty=false;
		origin.validate=(id,v)=>/^https?:\/\/[^\s]+$/i.test(v)?true:_("Enter a full HTTP(S) URL.");
		const autoTune=retain(s.taboption('kcp',form.Flag,'auto_tune',_("Automatic tuning")),'source');
		autoTune.default=autoTune.enabled;
		autoTune.rmempty=false;
		const renderAutoToggle=autoTune.renderWidget.bind(autoTune);
		autoTune.renderWidget=(id,index,value)=>{
			autoWasOn=(value??autoTune.default)===autoTune.enabled;
			tuneChecked=autoWasOn;
			tuneLabel.hidden=!autoWasOn;
			showTuning();
			return E('div',{'class':'ik-tune-control'},[renderAutoToggle(id,index,value),tuneLabel,retuneButton]);
		};
		autoTune.onchange=(event,id,value)=>{
			tuneChecked=value===autoTune.enabled;
			tuneLabel.hidden=!tuneChecked;
			if(value===autoTune.enabled && !autoWasOn && pendingTunePid===null)
				pendingTunePid=livePid;
			if(value===autoTune.disabled){
				for(const {field,statusName} of policyFields.values())
					field.getUIElement(id)?.setValue(manualValue(field,statusName,id));
			}
			showTuning();
		};
		// LuCI's generic handler disables and re-enables buttons independently of status.
		retuneButton.addEventListener('click',async()=>{
			if(retuneButton.disabled||retuneButton.hidden)return;
			retuneSending=true;
			showTuning();
			try {
				const r=await requestRetune();
				if(r?.accepted!==true)throw Error();
				retuneUntil=Date.now()+3500;
			} catch(e) {
				ui.addNotification(null,E('p',{},_("Could not queue retune. Check that automatic tuning is enabled and the server is running.")));
			} finally {
				retuneSending=false;
				showTuning();
			}
		});
		function policyField(field, statusName) {
			field.depends({role:'source',auto_tune:'0'});
			field.retain=true;
			const entry={field,statusName};
			policyFields.set(field.option,entry);
			field.cfgvalue=id=>manualValue(field,statusName,id);
			field.onchange=(event,id,value)=>{
				if(!field.isActive(id))return;
				manualDrafts.set(field.option,value);
				showTuning();
			};
			// Inherited values are displayed in manual mode without becoming UCI originals.
			field.write=()=>{};
			const auto=s.taboption('kcp',form.DummyValue,field.option+'_auto',field.title);
			auto.depends({role:'source',auto_tune:'1'});
			auto.renderWidget=()=>{
				const input=E('input',{'class':'cbi-input-text ik-tune-locked',type:'text',disabled:true,
					'aria-label':field.title});
				entry.input=input;
				showTuning();
				return input;
			};
			return field;
		}
		function policyNumber(name,title,def,min,max,desc,statusName=name) {
			return policyField(number('kcp',name,title,def,min,max,desc,null),statusName);
		}
		policyNumber('wire_mbps',_("Maximum upload speed (Mbps)"),62,1,65535,_("Manual mode uses the entered speed. Automatic mode adds 20% to the final speed test result."));
		policyNumber('mtu',_("MTU (bytes)"),1420,576,1420);
		policyNumber('sndwnd',_("Send window (packets)"),2048,16,4096);
		policyNumber('rcvwnd',_("Receive window (packets)"),2048,16,4096);
		policyNumber('interval',_("Update interval (ms)"),8,5,100,_("The effective minimum is 10 ms."),'interval_ms');
		policyNumber('resend',_("Fast retransmit threshold"),3,0,20,_("0 disables fast retransmit."));
		policyNumber('min_rto',_("Minimum retransmission timeout (ms)"),70,30,1000,undefined,'min_rto_ms');
		const fd=policyNumber('fec_data',_("FEC data shards"),0,0,64,_("0 + 0 disables FEC."));
		const fp=policyNumber('fec_parity',_("FEC parity shards"),0,0,16);
		fd.validate=fp.validate=id=>{
			const d=Number(fd.formvalue(id)), p=Number(fp.formvalue(id));
			return validFec(d,p)||_("Set both to 0 to disable FEC, or use at least 2 + 1.");
		};
		for(const [name,label] of [['nodelay',_("Low-latency mode")],['nocwnd',_("Disable KCP congestion window")]]){
			const field=policyField(s.taboption('kcp',form.Flag,name,label),name);
			field.default=field.enabled;
			field.rmempty=false;
		}

		const epg=retain(s.taboption('kcp',form.Value,'epg_url',_("XMLTV URL (optional)")),'source');
		epg.validate=(id,v)=>!v||/^https?:\/\/[^\s]+$/i.test(v)?true:_("Enter a full HTTP(S) URL.");
		number('kcp','buffer_mib',_("Send buffer limit (MiB)"),32,1,512);
		const logs=s.taboption('log',form.DummyValue,'runtime_log');
		logs.renderWidget=()=>log;

		const groupedOptions=new Set([autoTune.option,...Array.from(policyFields.keys()).flatMap(name=>[name,name+'_auto'])]);
		let tuneGroup;
		const renderOptions=s.renderOptions.bind(s);
		s.renderOptions=async(tab,id)=>{
			const rows=await renderOptions(tab,id);
			if(tab!=='kcp')return rows;
			const groupedRows=Array.from(rows.children).filter(row=>groupedOptions.has(row.dataset.name));
			if(!groupedRows.length)return rows;
			tuneGroup=E('fieldset',{'class':'ik-tune-group hidden'},[E('legend',{},_("Negotiable settings"))]);
			rows.insertBefore(tuneGroup,groupedRows[0]);
			groupedRows.forEach(row=>tuneGroup.appendChild(row));
			return rows;
		};
		const checkSectionDependencies=s.checkDepends.bind(s);
		s.checkDepends=(event,depth)=>{
			const changed=checkSectionDependencies(event,depth);
			if(!tuneGroup)return changed;
			const hidden=!autoTune.isActive('main');
			const changedVisibility=tuneGroup.classList.contains('hidden')!==hidden;
			tuneGroup.classList.toggle('hidden',hidden);
			return changed||changedVisibility;
		};


		const transport=kpi(_("Transport status"),health,hw,[channel,reserveChart]);
		transport.setAttribute('class','ik-kpi ik-transport-status');
		grid.appendChild(transport);
		grid.appendChild(E('div',{'class':'ik-kpi'},[rateLabel,rate,rateSub,trend.frame]));
		grid.appendChild(cacheCard);
		cards.forEach(c=>metricGrid.appendChild(c.node));
		refresh(data);
		return m.render().then(node=>E('div',{'class':'ik'},[
			E('style',{},css+layout), E('div',{'class':'ik-hero',role:'region','aria-label':_("StreamRelay overview")},[
				title,E('div',{'class':'ik-overview-facts'},[E('div',{},[roleFact,' · ',linkFact]),heartbeatFact,usageFact])
			]),
			grid,
			diagnostics,
			node
		]));
	}
});
