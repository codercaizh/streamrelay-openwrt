// Exercise both LuCI roles with sanitized statuses (no router credentials).
const fs = require('node:fs'), assert = require('node:assert/strict');
const uiCode = fs.readFileSync('dist/streamrelay.js','utf8');
const lines = fs.readFileSync('dist/po/zh_Hans/streamrelay.po','utf8').split(String.fromCharCode(10));
assert(!lines.some(line=>/^msg(?:id|str) /.test(line)&&/\\u[0-9a-f]{4}/i.test(line)), 'PO text must use UTF-8, not JSON Unicode escapes');
const catalog = new Map();
for (let i=0; i+1<lines.length; i++) {
    if(lines[i].startsWith('msgid "') && lines[i+1].startsWith('msgstr "'))
        catalog.set(JSON.parse(lines[i].slice(6)), JSON.parse(lines[i+1].slice(7)));
}
const english = value=>value;
const chinese = value=>({Source:'源地址',Receiver:'接收器'}[value] || catalog.get(value)||value);
assert(catalog.size > 100);
const menu = JSON.parse(fs.readFileSync('dist/streamrelay-menu.json','utf8'));
assert.equal(chinese(menu['admin/services/streamrelay-srt'].title), '视频流转发器（SRT）');
for(const match of uiCode.matchAll(/_[(]("[^"]*"|'[^']*')[)]/g)){
    const msgId=match[1][0]==='"'?JSON.parse(match[1]):match[1].slice(1,-1);
    assert(catalog.has(msgId), 'Missing Chinese translation: '+msgId);
    assert.equal(msgId,msgId.trim(), 'LuCI LMO canonicalizes lookup whitespace');
}
assert(!/[㐀-鿿]/u.test(uiCode), 'UI must not hardcode Chinese labels');
function E(tag, attrs, children) {
    const classes=new Set((attrs?.class||'').split(' '));
    return {tag, attrs:attrs||{}, children:children||[], dataset:{},style:{},textContent:'',
        classList:{contains(name){return classes.has(name);},toggle(name,on){if(on)classes.add(name);else classes.delete(name);}},
        setAttribute(k,v){this.attrs[k]=v;},removeAttribute(k){delete this.attrs[k];},
        appendChild(n){
            if(n.parent)n.parent.children=n.parent.children.filter(child=>child!==n);
            n.parent=this;
            this.children=[].concat(this.children,n);
        },
        insertBefore(n,before){n.parent=this;this.children.splice(this.children.indexOf(before),0,n);},
        addEventListener(name,cb){this['on'+name]=cb;}};

}
function flatten(n) {
    if (typeof n!=='object') return String(n);
    if (n.hidden) return '';
    return [n.textContent,...[].concat(n.children).map(flatten)].join(' ');
}
function find(n,predicate) {
    if (!n || typeof n!=='object') return undefined;
    if (predicate(n)) return n;
    for (const child of [].concat(n.children)) {
        const found=find(child,predicate);
        if (found) return found;
    }
}

async function check(role, translate, allowed) {
    let tick, current;
    const options = {};
    const set = {};
    const form = {Map: class {
        root = {querySelector:()=>null};
        data = {get:()=>role};
        save() {}
        reset() {}
        section() { return {
            tabs:{},
            tab(name,title){this.tabs[name]={title};},
            taboption(tab,type,name,title,description) { return options[name] = {
                tab,title,description,disabled:'0',items:{},value(key,label){this.items[key]=label;},
                depends(...pair){this.dependency=pair;},
                renderWidget(){return E('input');},
                getUIElement(){return {setValue(v){set[name]=v;}};},
            }; }
        }; }
        async render(){return E('form');}
    }};
    const browser={crypto:{getRandomValues:array=>array.fill(7)}};
    const api=[];
    const moduleView = new Function('E','view','form','rpc','poll','ui','document','_','globalThis',uiCode)(
        E,{extend:o=>o},form,{declare:r=>{api.push(r.method);return async()=>current;}},
        {add:cb=>tick=cb},{addNotification:()=>{},createHandlerFn:(_,fn)=>fn},{createElementNS:(_,name)=>E(name)},translate,browser);
    const t={transport:'srt', role,pid:101,ts:1750000000,streaming:true,cpu_pct:7.6,
        srt_latency_ms:350,wire_limit_mbps:0,wire_bytes:1e6,video_bytes:1e6,probe:{state:'connected',age_ms:100},
        session:{id:1,channel:'Test',ingress_mbps:15,http_mbps:13,acked_mbps:14,rtt_ms:37,
            retrans_bytes:2*1048576,recv_loss_packets:9,recv_drop_packets:2,send_drop_packets:3,estimated_buffer_ms:188,peak_http_gap_ms:190}};
    const status = updates=>({role,pid:101,now:t.ts,rss_kib:2000,telemetry:JSON.stringify({...t,...updates})});
    const node = await moduleView.render([status({}),{allowed,hex:'a'.repeat(64)}]);
    const includes = (text) => assert(flatten(node).includes(text), text+' missing in '+flatten(node));
    const excludes = (text) => assert(!flatten(node).includes(text), text+' unexpectedly visible');
    for(const name of ['auto_tune','mtu','nodelay','nocwnd','min_rto','fec_data','fec_parity','interval','resend','sndwnd','rcvwnd'])
        assert.equal(options[name],undefined);
    assert(!api.includes('retune'));
    assert.equal(options.srt_latency_ms.default,'300');
    assert.equal(options.srt_latency_ms.dependency,undefined);
    assert.equal(options.wire_mbps.default,'0');
    assert.deepEqual(options.wire_mbps.dependency,['role','source']);
    assert.equal(options.prebuffer_ms,undefined);
    assert.match(uiCode,/Startup latency \(SRT, ms\)/);
    assert.equal(options.shared_key.cfgvalue(),allowed?'a'.repeat(64):'');
    assert.equal(options.shared_key.readonly,!allowed);
    const button=find(options.shared_key.renderWidget('main',0,''),x=>x.tag==='button');
    assert.equal(!!button,allowed);
    if(button){button.attrs.click();assert.equal(set.shared_key,'07'.repeat(32));}
    includes(translate('StreamRelay SRT'));
    includes('350 ms');
    includes('37 ms');
    includes('7.6%');
    if(role==='source'){
        includes('14.00 Mbps');
        includes('2.0 MiB');
        includes(translate('SRT send drops'));
        excludes(translate('SRT receive drops'));
    }else{
        includes('13.00 Mbps');
        includes('188 ms');
        includes('190 ms');
        includes(translate('SRT receive drops'));
        excludes(translate('SRT send drops'));
    }
    t.ts++; current=status({wire_bytes:3e6,video_bytes:2e6}); await tick();
    includes('16.00 Mbps');
    t.ts++; current=status({session:{id:2,rtt_ms:null,retrans_bytes:null,recv_loss_packets:null}}); await tick();
    includes('—');
    excludes('37 ms');
    excludes('NaN');
    current=status({transport:'kcp'});await tick();
    excludes(translate('SRT round-trip time'));
    current={...status({}),pid:106};await tick();
    excludes(translate('SRT round-trip time'));
}
Promise.all([check('source',english,true),check('receiver',chinese,false)]).then(
    ()=>console.log('SRT LuCI roles, telemetry, translation and controls passed'),
    error=>{console.error(error);process.exitCode=1;}
);
