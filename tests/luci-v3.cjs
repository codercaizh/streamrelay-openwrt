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
assert.equal(chinese(menu['admin/services/streamrelay'].title), '视频流转发器');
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
async function check(index, translate=chinese, allowed=false) {
    const t = {role:index?'receiver':'source',pid:101,ts:1750000000,capacity_mib:index?0:32,
        queue_bytes:102400,peak_bytes:204800,wire_bytes:3200000,video_bytes:2500000,wire_drops:0,
        crypto:'armv8_aes_pmull',aes_bits:128,min_rto_ms:70,interval_ms:10,resend:3,sndwnd:2048,rcvwnd:2048,
        session:{id:404,ingress_bytes:2500000,ingress_mbps:8,srtt_ms:20,rto_ms:70,retrans_bytes:0,
            fast_retrans:0,timeout_retrans:0,window_pct:3,window_span:64,window_limit:2048,peak_span:90,
            udp_sent:288,udp_received:286,oldest_ms:20,peak_oldest_ms:25,pending:1,conversation:302,
            pcr_lag_ms:20,pcr_pid:31,http_gap_ms:18,peak_http_gap_ms:27,out_of_order:0,peak_out_of_order:1,
            http_bytes:2500000,http_mbps:8,transport_generation:1}};

    let tick, current, options={}, tabs=[], sectionTitle, formSection, groupSource=index===0;
    const manual={min_rto:'175',nocwnd:'0',wire_mbps:'65'}, updated={};
    const form={Map:class {
        save(){}
        reset(){}
        root={querySelector:()=>null};
        data={get:(_,id,name)=>manual[name]};
        section(_,id,type,title){sectionTitle=title;return formSection={
            tabs:{},
            checkDepends(){return false;},
            async renderOptions(tab){
                const rows=E('fragment');
                for(const [key,value] of Object.entries(options)){
                    if(value.tab!==tab)continue;
                    const row=E('div');
                    row.dataset.name=key;
                    rows.appendChild(row);
                }
                return rows;
            },
            tab(name,title){tabs.push(title);this.tabs[name]={title};},
            taboption(tab,type,key,title,description){return options[key]={
                tab,title,description,option:key,enabled:['role','enabled','auto_tune','smooth_pacing','adaptive_wire','nodelay','nocwnd'].includes(key)?'1':undefined,disabled:'0',items:{},value(k,label){this.items[k]=label;},parse(){},renderWidget(){return E('input',{type:'checkbox'});},isActive(){return groupSource;},getUIElement(){return {setValue(v){updated[key]=v;}};},depends(name,value){this.dependency=value===undefined?name:[name,value];}
            };}
        };}
        async render(){
            const node=E('form');
            node.appendChild(options.enabled.renderWidget('main',0,'0'));
            const rows=await formSection.renderOptions('kcp','main');
            formSection.checkDepends();
            rows.children.forEach(row=>node.children.push(row));
            return node;
        }
    }};
    let writeCalls=0, retuneCalls=0, note, randomCalls=0;
    const browser={crypto:{getRandomValues(value){
        assert(value instanceof Uint8Array && value.length===32);
        randomCalls++;
        return value.map((_,i) => i*3);
    }}};
    const moduleView = new Function('E','view','form','rpc','poll','ui','document','_','globalThis',uiCode)(
        E,{extend:o=>o},form,{declare:r=>async()=>{if (r.method==='set_key')writeCalls++;if(r.method==='retune'){retuneCalls++;return {accepted:true};}return current;}},
        {add:cb=>tick=cb},{createHandlerFn:(_,cb)=>cb,addNotification:(_,node)=>{note=flatten(node);}},
        {createElementNS:(_,tag)=>E(tag)},translate,browser);
    const audit='streamrelay-launch[101]: negotiation '+JSON.stringify({event:'client-policy-initial',
        detail:{mtu:1420,sndwnd:768,rcvwnd:2048,interval_ms:10,resend:7,min_rto_ms:30,fec_data:0,fec_parity:0,nodelay:true,nocwnd:true}});
    const status=()=>({role:t.role,pid:t.pid,now:t.ts,rss_kib:2355,telemetry:JSON.stringify(t),log:'Sat Dec 26 15:00:00 2026 daemon.err streamrelay-launch[101]: catalog channels=323\nSat Dec 26 15:00:01 2026 daemon.err streamrelay-launch[101]: tune KCP 第 1 / 3 轮未完成\n'+audit});
    const node=await moduleView.render([status(),{allowed,hex:'ab'.repeat(32)}]);
    const key=options.shared_key;
    const keyRow=key.renderWidget('main',0,'');
    const button=find(keyRow,x=>x.tag==='button');
    assert.equal(!!button,allowed);
    assert.equal(key.readonly,!allowed);
    assert.equal(key.password,false);
    assert.equal(key.cfgvalue(),allowed?'ab'.repeat(32):'');
    if (button) {
        assert.equal(flatten(button).trim(),translate('Generate random key'));
        assert.equal(button.attrs.type,'button');
        button.attrs.click();
        assert.equal(randomCalls,1);
        assert.equal(updated.shared_key, Array.from({length:32},(_,i)=>(i*3).toString(16).padStart(2,'0')).join(''));
        assert.match(updated.shared_key,/^[0-9a-f]{64}$/);
        assert.equal(writeCalls,0);
        browser.crypto=undefined;
        button.attrs.click();
        assert.match(note,translate===english?/Could not generate a key securely/:/无法安全生成密钥/);
        assert.equal(writeCalls,0);
        delete updated.shared_key;
    }
    t.policy={state:'synced',configured:{revision:'abc',mtu:1420,sndwnd:1536,rcvwnd:1536,fec_data:0,fec_parity:0}};
    t.probe={state:'connected',age_ms:1000,sent:2,received:2,rtt_ms:index?32:null};
    t.ts+=2;
    t.cpu_pct=12.3;
    t.streaming=true;
    t.session.channel='频道 A';
    current=status();
    await tick();
    const text=flatten(node);
    assert.deepEqual(options.role.items, translate===english
        ? {receiver:'Receiver',source:'Source'} : {receiver:'客户端',source:'服务端'});
    assert(catalog.has("StreamRelay receiver role") && catalog.has("StreamRelay source role"));
    if (translate===english) {
        assert.equal(node.children[1].children[0].textContent,'StreamRelay');
        assert.match(text,index?/Relay role: Client/:/Relay role: Server/);
        assert.match(options.runtime_log.renderWidget().textContent,/Initial client transport synchronized: MTU 1420/);
        assert.match(options.runtime_log.renderWidget().textContent,/Playlist loaded: 323 channels.*KCP round 1 \/ 3 did not complete/s);
        assert.match(text,/Last heartbeat: [0-9 -:]+.*CPU:12\.3% · Memory:2\.4MB/);
        assert.deepEqual(tabs,[index?'Receiver settings':'Source settings','Advanced settings','Runtime log']);
        console.log(t.role,'English render PASS');
        return;
    }
    assert.match(text,/上次心跳：\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}.*CPU:12\.3% · 内存:2\.4MB/);
    assert.match(text,/当前频道 频道 A/);
    assert.match(options.runtime_log.renderWidget().textContent,/客户端首次同步传输参数：MTU 1420/);
    assert.match(options.runtime_log.renderWidget().textContent,/已加载播放列表：323 个频道.*KCP 第 1 \/ 3 轮未完成/s);
    assert.doesNotMatch(flatten(node.children[1]),/PID \d+|开机启动|鉴权与密钥|重启/);
    assert.equal(sectionTitle,'设置');
    assert.deepEqual(tabs,[index?'客户端设置':'服务端设置','高级设置','运行日志']);
    assert.equal(options.source_playlist.tab,'link');
    assert.equal(options.client_address,undefined);
    for (const key of ['epg_url','buffer_mib','wire_mbps','mtu'])
        assert.equal(options[key].tab,'kcp');
    assert.equal(options.runtime_log.tab,'log');
    const liveLog=options.runtime_log.renderWidget();
    liveLog.clientHeight=100;
    liveLog.scrollHeight=500;
    current={...status(),log:'new diagnostic line'};
    await tick();
    assert.equal(liveLog.scrollTop,500);
    for(const key of ['media_mbps','smooth_pacing','adaptive_wire','dscp'])assert.equal(options[key],undefined);
    assert.equal(options.negotiation,undefined);
    options.role.onchange(null,'main',index?'source':'receiver');
    assert.equal(options.role.default,index?'receiver':'source');
    const roleHeadline=find(node,x=>x.attrs.class==='ik-overview-facts').children[0].children[0];
    assert.equal(roleHeadline.textContent,index?'角色：服务端':'角色：客户端');
    current=status();await tick();
    assert.equal(roleHeadline.textContent,index?'角色：服务端':'角色：客户端','polling must not overwrite the form selection');
    options.role.onchange(null,'main',index?'receiver':'source');
    assert.equal(roleHeadline.textContent,index?'角色：客户端':'角色：服务端');

    assert.equal(options.shared_key.tab,'link');
    assert.equal(options.prebuffer_ms.default,'500');
    assert.deepEqual(options.prebuffer_ms.dependency,['role','receiver']);
    assert.equal(options.enabled.default,'0');
    assert.equal(options.auto_tune.default,'1');
    const defaultAuto=options.auto_tune.renderWidget('main',0,undefined);
    assert.equal(defaultAuto.children[1].hidden,false);
    assert.equal(defaultAuto.children[1].textContent,'待协商');
    assert.equal(options.wire_probe_attempts,undefined);
    assert.equal(options.auto_tune_progress,undefined);
    const group=find(node,n=>n.tag==='fieldset' && n.attrs.class?.includes('ik-tune-group'));
    assert(group);
    assert.match(flatten(group.children[0]),/可协商参数/);
    assert.equal(group.classList.contains('hidden'),!!index);
    assert.deepEqual(group.children.slice(1).map(row=>row.dataset.name),[
        'auto_tune',...['wire_mbps','mtu','sndwnd','rcvwnd','interval','resend','min_rto','fec_data','fec_parity','nodelay','nocwnd']
            .flatMap(name=>[name,name+'_auto'])
    ]);
    const wire=find(node,n=>n.dataset.name==='wire_mbps');
    assert(wire && group.children.includes(wire));
    assert(!group.children.includes(find(node,n=>n.dataset.name==='buffer_mib')));
    groupSource=!groupSource;
    formSection.checkDepends();
    assert.equal(group.classList.contains('hidden'),!index);
    const autoControl=options.auto_tune.renderWidget('main',0,'0');
    assert.equal(autoControl.children[0].attrs.type,'checkbox');
    assert.equal(autoControl.children[1].hidden,true);
    options.auto_tune.onchange(null,'main','1');
    assert.equal(autoControl.children[1].hidden,false);
    assert.ok(Object.keys(options).indexOf('nocwnd_auto')<Object.keys(options).indexOf('epg_url'));
    assert.deepEqual(options.mtu.dependency,{role:'source',auto_tune:'0'});
    assert.equal(options.mtu.retain,true);
    assert.deepEqual(options.mtu_auto.dependency,{role:'source',auto_tune:'1'});
    const agreedMtu=options.mtu_auto.renderWidget();
    assert.equal(agreedMtu.attrs.disabled,true);
    assert.match(agreedMtu.attrs.class,/ik-tune-locked/);
    assert.equal(agreedMtu.value,'待协商');
    assert.equal(autoControl.children[1].textContent,'待协商');
    t.tune={state:'testing'};
    current=status();await tick();
    assert.equal(agreedMtu.value,'待协商', 'an unsaved draft must not show stale testing');
    t.pid++;
    t.tune={state:'waiting'};
    current=status();await tick();
    assert.equal(agreedMtu.value,'待协商');
    assert.match(autoControl.children[1].textContent,/待协商.*等待客户端连接/);
    t.tune={state:'testing',completed:2,total:10,stage:'policy',peak_delivery_mbps:58.4};
    current=status();await tick();
    assert.equal(agreedMtu.value,'协商中');
    const agreedWire=options.wire_mbps_auto.renderWidget();
    assert.equal(agreedWire.value,'协商中');
    assert.match(autoControl.children[1].textContent,/KCP 协商中.*2 \/ 10 轮/);
    const agreedRto=options.min_rto_auto.renderWidget();
    assert.equal(agreedRto.value,'协商中');
    const agreedWindowFlag=options.nocwnd_auto.renderWidget();
    assert.equal(agreedWindowFlag.value,'协商中');
    t.wire_limit_mbps=58;
    t.tune={state:'ready',wire_tested:true,delivery_mbps:58.4,sample:{mbps:48.5},latest:{wire_mbps:58,mtu:1380,min_rto_ms:90,nocwnd:true,fec_data:12,fec_parity:2}};
    current=status();await tick();
    assert.equal(agreedMtu.value,'1380');
    assert.equal(agreedWire.value,'58（原始值：65）');
    assert.match(autoControl.children[1].textContent,/实测交付 58\.4 Mbps/);
    assert.equal(agreedRto.value,'90（原始值：175）');
    assert.equal(agreedWindowFlag.value,'开启（原始值：关闭）');
    options.auto_tune.onchange(null,'main','0');
    assert.equal(autoControl.children[1].hidden,true);
    assert.equal(updated.mtu,'1380');
    assert.equal(updated.wire_mbps,'65');
    assert.equal(updated.min_rto,'175');
    assert.equal(updated.nocwnd,'0');
    assert.equal(updated.fec_parity,'2');
    assert.equal(options.remote_host.title,'服务端地址');
    assert.equal(options.remote_port.title,'服务端的 KCP 端口');
    assert.equal(options.source_port.title,'监听UDP端口');
    assert.equal(options.source_port.description,undefined);
    assert.equal(options.http_port.title,'本地监听端口');
    const top=node.children[1], runtime=find(node,x=>x.attrs.class==='ik-service-state');
    assert.equal(top.children[0].textContent,'视频流转发器');
    assert.equal(top.children.length,2);
    const facts=top.children[1].children;
    assert.equal(facts.length,3);
    assert.equal(facts[0].children[1],' · ');
    assert.match(facts[0].children[0].textContent,index?/^角色：客户端$/:/^角色：服务端$/);
    assert.match(facts[1].textContent,/^上次心跳：\d{4}-/);
    assert.equal(facts[2].textContent,'CPU:12.3% · 内存:2.4MB');
    assert.match(flatten(top),index?/角色：客户端/:/角色：服务端/);
    const linkState=find(top,x=>x.attrs.class==='ik-link-state');
    assert.equal(linkState.dataset.state,'connected');
    assert.equal(linkState.textContent,'已连接');
    assert(!find(top,x=>x.tag==='button'));
    assert.equal(runtime.dataset.state,'running');
    assert.equal(runtime.textContent,'运行中');
    const switchRow=find(node,x=>x.attrs.class==='ik-service-toggle');
    assert.equal(switchRow.children[1],runtime);
    assert.equal(switchRow.children[0].attrs.type,'checkbox');
    assert.doesNotMatch(text,/rust-0\.[34]|10\.0\./);
    if(index)assert.doesNotMatch(text,/AES-128-GCM|硬件指令未确认/);
    const details=node.children.find(n=>n.tag==='details');
    const transfer=node.children[2].children[0];
    assert.equal(transfer.attrs.class,'ik-kpi ik-transport-status');
    const reserve=find(transfer,n=>n.attrs.class==='ik-reserve-chart');
    assert(reserve);
    assert(!find(details,n=>n.attrs['aria-label']==='起播预缓冲约 60 秒'));
    assert.match(flatten(details.children[0]),/传输详情.*KCP/);
    assert(!flatten(details.children[0]).includes('abc'));
    assert.match(flatten(details.children[1]),/配置版本.*abc/);
    t.policy.state='next';t.policy.active={revision:'older'};
    current=status();await tick();assert.match(flatten(details),/新会话生效.*直播版本.*older/);
    if (index===0) {
        assert.equal(options.min_rto.default,'70');
        assert.equal(options.sndwnd.default,'2048');
        assert.equal(options.rcvwnd.default,'2048');
        assert.match(text,/会话发送 UDP/);
        assert.equal(options.resend.default,'3');
        assert.match(text,/最早未确认段/);
        assert.match(text,/最小 RTO 70 ms/);
    } else {
        assert.match(text,/会话接收 UDP.*起播预缓冲/);
        assert.doesNotMatch(text,/应用缓存|会话发送 UDP/);
        assert.match(text,/已同步.*MTU.*1420.*FEC.*0\+0/);
        assert.match(text,/PCR 累计落后/);
        assert.match(text,/HTTP 交付/);
        assert.match(text,/PCR PID/);
        t.prebuffer_ms=500;
        t.session.startup_remaining_ms=220;
        t.session.startup_buffer_bytes=1200000;
        t.ts++;
        current=status();await tick();
        assert.match(flatten(details),/约 220 ms 后起播/);
        const chart=find(reserve,n=>n.attrs['aria-label']==='起播预缓冲约 60 秒');
        assert(chart && reserve.hidden);
        delete t.session.startup_remaining_ms;
        t.session.startup_wait_ms=501;
        t.session.estimated_buffer_ms=376;
        t.ts++;
        current=status();await tick();
        assert.match(flatten(details),/376 ms 剩余（估算）/);
        assert.equal(reserve.hidden,false);
        assert.match(flatten(transfer),/当前频道 频道 A.*起播预缓冲.*剩余估算 376 ms/);
        assert.match(flatten(node),/已交付 2\.4 MiB/);
        t.session.estimated_buffer_ms=0;
        t.ts++;
        current=status();await tick();
        const line=find(chart,n=>n.tag==='polyline');
        assert.equal(line.attrs.points.split(' ').length,2);
        assert.match(flatten(details),/0 ms 剩余（估算）/);
        t.session.transport_generation=2;
        t.session.estimated_buffer_ms=50;
        t.ts++;
        current=status();await tick();
        assert.equal(line.attrs.points.split(' ').length,1);
    }
    assert(text.includes('已连接'));
    t.probe.state=index?'connecting':'disconnected';current=status();await tick();
    assert.equal(linkState.textContent,'未连接');
    assert.equal(linkState.dataset.state,'disconnected');
    if(index){
        t.probe={state:'failed',activity:'probe',failure:'dns',misses:1,received:0};
        current={...status(),log:'streamrelay-launch[101]: probe failed wrong.invalid:2100 reason=dns'};await tick();
        assert.equal(linkState.textContent,'连接失败');
        assert.equal(linkState.dataset.state,'failed');
        assert.match(options.runtime_log.renderWidget().textContent,/无法解析服务端地址/);
        t.probe={state:'connecting'};
    }

    delete t.session; t.streaming=false; t.ts++;
    current=status(); await tick(); assert.match(flatten(node),/待播放/);
    assert.doesNotMatch(flatten(node),/当前频道/);
    assert(reserve.hidden);
    assert.match(flatten(transfer),/传输状态\s+等待播放/);
    if(index)assert.doesNotMatch(flatten(transfer),/AES-|权威查询/);
    options.role.onchange(null,'main',index?'source':'receiver');
    current={...status(),role:index?'source':'receiver'}; await tick();
    assert.equal(top.children[0].textContent,'视频流转发器');
    assert.match(flatten(top),index?/角色：服务端/:/角色：客户端/);
    current={}; await tick();
    assert.equal(node.children[2].hidden,true);
    assert.equal(details.hidden,true);
    assert.equal(runtime.textContent,'未启动');
    assert.equal(runtime.dataset.state,'stopped');
    assert.equal(linkState.textContent,'未启动');
    assert.equal(linkState.dataset.state,'stopped');
    assert.equal(facts[2].textContent,'CPU:0% · 内存:0MB');
    assert.match(flatten(top),/上次心跳：无/);
    assert.doesNotMatch(flatten(node),/暂无数据/);
    t.probe.state='connected';
    current={...status(),now:t.ts+60}; await tick();
    assert.equal(linkState.textContent,'未连接');
    assert.match(flatten(top),/上次心跳：无/);
    current={...status(),telemetry:''}; await tick();
    assert.equal(node.children[2].hidden,true);
    assert.equal(runtime.title,'正在等待实时监控数据。');
    assert.equal(runtime.dataset.state,'running');
    const retune=autoControl.children[2];
    assert.equal(retune.textContent,'重新协商');
    assert.equal(retune.hidden,true);
    options.auto_tune.onchange(null,'main','1');
    if(allowed){
        t.tune={state:'ready',retune_supported:true};
        t.pid++;
        current=status();await tick();
        assert.equal(retune.hidden,false);
        assert.equal(retune.disabled,false);
        const click=retune.onclick();
        assert.equal(retune.textContent,'待协商');
        assert.equal(retune.disabled,true);
        assert.equal(agreedMtu.value,'待协商');
        await retune.onclick();
        await click;
        assert.equal(retuneCalls,1);
        assert.equal(retune.disabled,true);
        assert.match(autoControl.children[1].textContent,/已排队重新协商/);
        t.tune={state:'testing',retune_supported:true};
        current=status();await tick();
        assert.equal(retune.textContent,'协商中');
        assert.equal(retune.disabled,true);
        assert.equal(agreedWire.value,'协商中');
        t.tune={state:'ready',retune_supported:true,latest:{mtu:1380}};
        current=status();await tick();
        assert.equal(retune.textContent,'重新协商');
        assert.equal(retune.disabled,false);
        assert.equal(agreedMtu.value,'1380');
    }else{
        assert.equal(retune.hidden,true);
        await retune.onclick();
        assert.equal(retuneCalls,0);
    }
    console.log(t.role,'render, polling, idle, offline PASS');
}
// Run the real argument validation with a temporary UCI stub and backend.
function checkLauncher() {
    const { spawnSync } = require('node:child_process');
    const os = require('node:os');
    const path = require('node:path');
    const d = fs.mkdtempSync(path.join(os.tmpdir(), 'streamrelay-launch-test-'));
    try {
        const base = path.join(d,'etc');
        const runtime = path.join(d,'runtime');
        fs.mkdirSync(base);
        fs.writeFileSync(path.join(base,'key'), Buffer.alloc(32, 42), { mode:0o600 });
        fs.writeFileSync(path.join(d,'uci'), [
            '#!/bin/sh',
            'case "$3" in',
            'streamrelay.main.enabled) [ "$MOCK_ENABLED" = empty ] || printf "%s\\n" "$MOCK_ENABLED";;',
            'streamrelay.main.role) printf "%s\\n" "$MOCK_ROLE";;',
            'streamrelay.main.remote_host) echo 2001:db8::5;;',
            'streamrelay.main.listen_address) echo "$MOCK_LAN";;',
            'streamrelay.main.client_address) echo 192.0.2.99;;',
            'streamrelay.main.wan_device) echo "$MOCK_WAN";;',
            'streamrelay.main.auto_tune) [ -z "$MOCK_TUNE" ] || echo "$MOCK_TUNE";;',
            'streamrelay.main.source_playlist) echo "$MOCK_ORIGIN";;',
            'network.lan.ipaddr) echo 192.0.2.1/24;;',
            '*) exit 1;;',
            'esac',
        ].join('\n')+'\n',{mode:0o700});
        fs.writeFileSync(path.join(d,'backend'),'#!/bin/sh\nprintf "%s\\n" "$@"\n',{mode:0o700});
        const launcher = fs.readFileSync('dist/streamrelay-launch','utf8')
            .replace('base=/etc/streamrelay', 'base="'+base+'"')
            .replace('runtime=/var/run/streamrelay','runtime="'+runtime+'"')
            .replace('relay=/usr/bin/streamrelay','relay="'+d+'/backend"');
        const file=path.join(d,'launcher');
        fs.writeFileSync(file,launcher,{mode:0o700});
        function run(opts={}) {
            return spawnSync('sh',[file],{encoding:'utf8',env:{...process.env,
                PATH:d+':'+process.env.PATH,MOCK_ENABLED:'1',MOCK_ROLE:'receiver',MOCK_LAN:'',
                MOCK_WAN:'',MOCK_ORIGIN:'',MOCK_TUNE:'',...opts}});
        }
        assert.notEqual(run({MOCK_ENABLED:'0'}).status,0);
        assert.notEqual(run({MOCK_ROLE:'source'}).status,0);
        assert.notEqual(run({MOCK_ROLE:'source',MOCK_ORIGIN:'file:///etc/config/network'}).status,0);
        const rx=run();
        assert.equal(rx.status,0,rx.stderr);
        assert.match(rx.stdout, /-listen\n\[::\]:5142\n/);
        assert.doesNotMatch(rx.stdout, /-lan\n/);
        assert.match(rx.stdout, /-remote\n\[2001:db8::5\]:2100\n/);
        assert.doesNotMatch(rx.stdout, /pppoe-wan|legacy-http|-client|192\.0\.2\.99/);
        const tx=run({MOCK_ROLE:'source',MOCK_ORIGIN:'https://source.example/playlist.m3u',MOCK_WAN:'eth9'});
        assert.equal(tx.status,0,tx.stderr);
        assert.match(tx.stdout, /-source-playlist\nhttps:\/\/source\.example\/playlist\.m3u\n/);
        assert.match(tx.stdout, /-listen\n\[::\]:2100\n/);
        assert.doesNotMatch(tx.stdout, /-wan|eth9/);
        assert.match(tx.stdout, /-auto-tune\n1\n/);
        assert.doesNotMatch(rx.stdout, /-auto-tune/);
        const txManual=run({MOCK_ROLE:'source',MOCK_ORIGIN:'https://source.example/playlist.m3u',MOCK_TUNE:'0'});
        assert.equal(txManual.status,0,txManual.stderr);
        assert.doesNotMatch(txManual.stdout, /-auto-tune/);
        const defaults=fs.readFileSync('dist/streamrelay.config','utf8');
        assert.match(defaults,/option auto_tune '1'/);
        assert.match(defaults,/option enabled '0'/);
        const rpc=fs.readFileSync('dist/streamrelay-rpc','utf8');
        const acl=JSON.parse(fs.readFileSync('dist/luci-app-streamrelay.json','utf8'));
        assert(rpc.includes('LC_ALL=C awk'), 'hex decoding must be byte-oriented in any router locale');
        assert.match(rpc, /call:key_access\)[\s\S]*hexdump/);
        assert(acl['luci-app-streamrelay'].write.ubus.streamrelay.includes('key_access'));
        assert(!acl['luci-app-streamrelay'].read.ubus.streamrelay.includes('key_access'));
        assert(acl['luci-app-streamrelay'].write.ubus.streamrelay.includes('retune'));
        assert(!acl['luci-app-streamrelay'].read.ubus.streamrelay.includes('retune'));
        console.log('safe default and launcher validation PASS');
    } finally {
        fs.rmSync(d,{recursive:true,force:true});
    }
}
(async()=>{checkLauncher();await check(0);await check(2,chinese,true);await check(0,english,true);await check(2,english)})().catch(e=>{console.error(e);process.exitCode=1});
