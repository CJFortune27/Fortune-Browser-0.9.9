// FUENTE OFICIAL del panel de WhatsApp. wa/wa.js se genera con `npm run build`; no se edita a mano.
import{initWasmEngine,createWhatsAppClient,encodeProto,decodeMessageWireBatch,getWasmMemoryBytes,proto}from'@oxidezap/whatsapp-rust-bridge';
import qrcode from'qrcode-generator';
import{classify,classifyWeb,preview,jid,b64,num,fileSize,Lru}from'./msg.js';
import{openDb,pack,unpack,msgKey}from'./db.js';
import{webmToOgg,waveform,clock}from'./audio.js';

const $=id=>document.getElementById(id);
const send=m=>ipc.postMessage('wa '+m);
const el=(tag,cls,text)=>{const e=document.createElement(tag);if(cls)e.className=cls;if(text!=null)e.textContent=text;return e};
const button=(cls,text,fn)=>{const b=el('button',cls,text);b.type='button';b.onclick=ev=>{ev.stopPropagation();fn(ev)};return b};
// Maps auxiliares de UI: límites por antigüedad/orden para evitar crecimiento indefinido.
function setBounded(map,key,value,max,dispose){if(map.has(key))map.delete(key);map.set(key,value);while(map.size>max){const first=map.keys().next().value,old=map.get(first);map.delete(first);dispose?.(old,first)}}
const status=t=>$('waStatus').textContent=t;
const fail=(what,x)=>{status(what+': '+(x?.message||x));console.error('Fortune WhatsApp:',what,x)};
const fromB64=s=>{const bin=atob(s||''),a=new Uint8Array(bin.length);for(let i=0;i<bin.length;i++)a[i]=bin.charCodeAt(i);return a};
const b64url=a=>b64(a).replace(/\+/g,'-').replace(/\//g,'_').replace(/=+$/,'');
const hm=t=>t?new Date(t*1000).toLocaleTimeString([],{hour:'2-digit',minute:'2-digit'}):'';
const day=t=>new Date(t*1000).toLocaleDateString([],{day:'numeric',month:'short',year:'numeric'});

const db=await openDb(),{store}=db;
let client,online=false;

/* ───────── Relé: sesión, HTTP y transferencias ───────── */
let gen=0,handle,seq=(Math.floor(Date.now()/1000)%1e6)*1000;
const waits=new Map(),acks=new Map(),xfers=new Map();
window.waNet={open:g=>g==gen&&handle.onConnected(),data:(g,d)=>g==gen&&handle.onData(fromB64(d)),closed:g=>g==gen&&handle.onDisconnected()};
window.waHttp=async(id,statusCode)=>{
  const done=waits.get(id);
  // Si JS ya canceló/expiró la petición, no materializar una respuesta que nadie consumirá.
  if(!done){send('drop '+id);return}
  waits.delete(id);
  let body=new Uint8Array();
  try{body=new Uint8Array(await(await fetch('/wa-res/'+id)).arrayBuffer())}catch{statusCode=599}
  done({statusCode,body});
};
window.waAck=(id,r)=>{const a=acks.get(id);acks.delete(id);if(a){clearTimeout(a.timer);r.error?a.no(new Error(r.error)):a.ok()}};
window.waXfer=(id,r)=>{
  const x=xfers.get(id);if(!x)return;
  if(r.state==='run')return x.progress?.(r.done,r.total);
  xfers.delete(id);
  r.state==='done'?x.ok(r):x.no(new Error(r.error));
};
async function sendChunks(id,bytes){
  for(let o=0;o<bytes.length;o+=524288){
    await new Promise((ok,no)=>{
      const timer=setTimeout(()=>{acks.delete(id);send('drop '+id);no(new Error('Tiempo agotado al enviar un fragmento'))},120000);
      acks.set(id,{ok,no,timer});send(`chunk ${id} `+b64(bytes.subarray(o,o+524288)));
    });
  }
}
const transfer=(cmd,id,args,progress)=>new Promise((ok,no)=>{
  const timer=setTimeout(()=>{xfers.delete(id);send('drop '+id);no(new Error('La transferencia tardó demasiado y se canceló'))},30*60*1000);
  xfers.set(id,{ok:v=>{clearTimeout(timer);ok(v)},no:e=>{clearTimeout(timer);no(e)},progress});
  send(`${cmd} ${id} `+JSON.stringify(args));
});
const transport={connect:h=>{handle=h;send('open '+ ++gen)},send:d=>send('send '+b64(d)),disconnect:()=>send('close')};
const http={async execute(u,m,h,body){
  const id=++seq;
  let inline='';
  if(body?.length>700000)await sendChunks(id,body);else if(body)inline=b64(body);
  return new Promise((ok,no)=>{
    const timer=setTimeout(()=>{waits.delete(id);send('drop '+id);no(new Error('Tiempo agotado en la solicitud multimedia'))},120000);
    waits.set(id,result=>{clearTimeout(timer);ok(result)});
    send(`http ${id} `+JSON.stringify({u,m,h:h||{},b:inline}));
  });
}};

/* ───────── Estado (en memoria solo metadatos; los mensajes viven en IndexedDB) ───────── */
const chats=new Map(),names={},alias={},book={};
let unarchiveOnMessage=false,showStatuses=false,statusUrl='';
const STATUS='status@broadcast',statuses=new Map(),statusRows=new Map();
const canon=j=>alias[j]||j;
const chat=j=>chats.get(j)||chats.set(j,{name:'',unread:0,ts:0,msgs:[],preview:'',archived:false,ur:[]}).get(j);
const dirty=new Set();let saveTimer;
function save(j){dirty.add(j);saveTimer??=setTimeout(flush,400)}
function flush(){clearTimeout(saveTimer);saveTimer=null;for(const k of dirty)if(chats.has(k))store.set('ui_chats',k,pack(chats.get(k)));dirty.clear()}
addEventListener('pagehide',flush);
const isGroup=j=>j.endsWith('@g.us');
const title=j=>{
  if(j==='status@broadcast')return'Estados';
  const n=book[j]?.alias||book[j]?.book||names[j]||chats.get(j)?.name;
  if(n)return n;
  if(j.endsWith('@s.whatsapp.net'))return'+'+j.split('@')[0];
  return isGroup(j)?'Grupo':j.endsWith('@lid')?'Contacto sin nombre':'Contacto';
};
function setName(j,n){j=canon(jid(j));n=String(n||'').trim();if(!j||!n||names[j]===n)return;names[j]=n;store.set('ui_names',j,pack(n));schedule()}
function setBook(j,key,v){j=canon(jid(j));if(!j)return;const e=book[j]||={};v=String(v||'').trim();if(v)e[key]=v;else delete e[key];store.set('ui_book',j,pack(e));schedule()}
async function link(l,p){
  l=jid(l);p=jid(p);
  if(!l.endsWith('@lid')||!p.endsWith('@s.whatsapp.net'))return;
  if(alias[l]!==p){alias[l]=p;store.set('ui_alias',l,new TextEncoder().encode(p))}
  if(book[l]){book[p]={...book[l],...book[p]};delete book[l];store.set('ui_book',p,pack(book[p]));store.delete('ui_book',l)}
  if(names[l]&&!names[p])setName(p,names[l]);
  const o=chats.get(l);
  if(!o)return;
  const t=chat(p);
  if(!t.name)t.name=o.name;
  if((o.ts||0)>=(t.ts||0)){t.ts=o.ts;t.preview=o.preview||t.preview}
  t.unread=(t.unread||0)+(o.unread||0);
  t.ur=[...(t.ur||[]),...(o.ur||[])].slice(-100);
  if(o.archApp||o.archived){t.archived=o.archived;t.archApp=o.archApp}
  await db.migrate(l,o);
  chats.delete(l);
  await store.delete('ui_chats',l);
  await db.move(l,p);
  save(p);
  if(win.jid===l)await openChat(p);
}

/* ───────── Cola: los eventos se aplican en orden ───────── */
let queue=Promise.resolve();
const enqueue=fn=>queue=queue.then(fn).catch(x=>fail('Error al procesar datos',x));

function record(c,{id,t,me,p,st}){return{v:2,id,t,me,p,st,kind:c.kind,text:c.text,...(c.md?{md:c.md}:{}),...(c.bg?{bg:c.bg}:{})}}

async function applyChange(j,c,sender){
  const change=m=>{
    if(c.event==='revoke')return{...m,kind:'deleted',text:'🚫 Mensaje eliminado',md:undefined,rx:undefined};
    if(c.event==='edit')return{...m,text:c.text,edited:1};
    const rx={...m.rx};c.emoji?rx[sender]=c.emoji:delete rx[sender];
    return{...m,rx};
  };
  const next=await db.update(j,c.target,change);
  if(next)patch(j,next);
}

async function onMessage(info,content){
  const s=info.source,me=!!s.is_from_me;
  const sender=jid(s.sender),raw=jid(s.chat);
  if(s.is_group)await link(sender,s.sender_alt);else await link(raw,me?s.recipient_alt:s.sender_alt);
  const j=canon(raw),p=canon(sender),isStatus=j==='status@broadcast';
  if(!content||!j)return;
  if(info.push_name&&!me){
    if(s.is_group||isStatus)setName(p,info.push_name);
    else if(!names[j])setName(j,info.push_name);
  }
  if(isStatus){
    if(content.event==='revoke')dropStatus(content.target);
    else if(!content.event&&content.kind!=='system')addStatus(record(content,{id:info.id,t:info.timestamp,me,p,st:1}));
    return;
  }
  if(content.event)return applyChange(j,content,me?'me':p);
  const m=record(content,{id:info.id,t:info.timestamp,me,p,st:1});
  const added=await db.put(j,[m]);
  const c=chat(j);
  if(!added.length){const cur=await db.update(j,m.id,x=>x);if(cur)patch(j,cur);return}
  if(m.t>=c.ts){c.ts=m.t;c.preview=preview(content)}
  if(c.archived&&unarchiveOnMessage&&!me)c.archived=false;
  if(!me&&content.kind!=='system'){
    c.unread++;
    c.ur=[...(c.ur||[]),[m.id,p]].slice(-100);
    const visible=j===win.jid&&!$('wa').hidden;
    if(!visible&&!c.archived&&globalThis.Notification?.permission==='granted')
      new Notification(title(j),{body:(s.is_group?title(p)+': ':'')+preview(content)});
  }
  save(j);
  append(j,m);
  if(j===win.jid)markRead();
  schedule();
}

async function onHistory(d){
  status('Sincronizando chats… '+(d.progress!=null?d.progress+'%':''));
  for(const p of d.phoneNumberToLidMappings||[])await link(p.lidJid,p.pnJid);
  for(const p of d.inlineContacts||[]){
    await link(p.lidJid,p.pnJid);
    const j=canon(jid(p.pnJid||p.lidJid));
    if(j)setBook(j,'book',p.fullName||p.firstName);
  }
  let touched=false;
  for(const v of d.conversations||[]){
    const rawId=jid(v.id),pn=jid(v.pnJid||v.newJid)||(rawId.endsWith('@s.whatsapp.net')?rawId:''),lid=jid(v.lidJid||v.oldJid)||(rawId.endsWith('@lid')?rawId:'');
    if(rawId===STATUS){for(const h of v.messages||[])historyStatus(h.message);continue}
    await link(lid,pn);
    const j=canon(rawId||pn||lid);
    if(!j)continue;
    const c=chat(j);
    if(!names[j])setName(j,v.name||v.displayName);
    if(Object.hasOwn(v,'unreadCount'))c.unread=num(v.unreadCount);
    // El estado sincronizado desde la app manda sobre el historial.
    if(Object.hasOwn(v,'archived')&&!c.archApp)c.archived=!!v.archived;
    c.ts=Math.max(c.ts,num(v.conversationTimestamp??v.lastMsgTimestamp));
    const list=[];let newest=null;
    for(const h of v.messages||[]){
      const w=h.message;
      if(!w?.key?.id)continue;
      const content=classifyWeb(w),me=!!w.key.fromMe,sender=canon(jid(w.key.participant||w.participant))||(me?'me':j);
      if(w.pushName&&!me&&!isGroup(j)&&!names[j])setName(j,w.pushName);
      else if(w.pushName&&!me&&isGroup(j))setName(sender,w.pushName);
      if(!content||content.event)continue;
      const m=record(content,{id:w.key.id,t:num(w.messageTimestamp),me,p:sender,st:num(w.status)>=4?3:num(w.status)===3?2:1});
      list.push(m);
      if(!newest||m.t>newest.t)newest=m;
    }
    await db.put(j,list);
    if(newest&&newest.t>=c.ts-1)c.preview=preview(newest);
    if(j===win.jid&&list.length)touched=true;
    save(j);
  }
  for(const w of d.statusV3Messages||[])historyStatus(w);
  for(const p of d.pushnames||[]){const j=canon(jid(p.id));if(j&&p.pushname&&!names[j])setName(j,p.pushname)}
  if(d.isFinalBatch)status('Sincronización completada');
  if(touched)await reloadWindow();
  schedule();
}

async function onReceipt(d){
  const k=JSON.stringify(d.type),st=/Read|Played/.test(k)?3:/Deliver/.test(k)?2:0,j=canon(jid(d.source.chat));
  if(!st||!chats.has(j))return;
  for(const id of d.message_ids){const m=await db.update(j,id,m=>m.me?{...m,st:Math.max(m.st||1,st)}:m);if(m)patch(j,m)}
}

const linked=v=>{try{v?localStorage.waLinked=1:localStorage.removeItem('waLinked')}catch{}};
function onEvent(e){
  const d=e.data;
  switch(e.type){
    case'qr':{$('waBox').classList.add('qr-mode');const q=qrcode(0,'L');q.addData(d.code);q.make();$('waQr').src=q.createDataURL(4,8);status('Escanea desde Dispositivos vinculados');return}
    case'connected':
      online=true;linked(true);$('waBox').classList.remove('qr-mode');$('waQr').removeAttribute('src');status('Conectado');
      client?.groupFetchAllParticipating().then(g=>{for(const[j,v]of Object.entries(g)){chat(j);setName(j,v.subject)}schedule()}).catch(()=>{});
      picTried.clear();failed.clear();schedule(true);pump();return;
    case'disconnected':online=false;status('Reconectando…');return;
    case'logged_out':linked(false);status('Sesión cerrada');wipe();return;
    case'receipt':return void enqueue(()=>onReceipt(d));
    case'history_sync':return void enqueue(()=>onHistory(d));
    case'message':return void enqueue(()=>onMessage(d.info,classify(d.message)));
    case'undecryptable_message':{
      const i=d.info,s=i.source;
      const text=d.unavailable_type==='view_once'?'Visualización única · ábrelo en el teléfono':'🕓 Esperando el mensaje. Abre WhatsApp en tu teléfono.';
      return void enqueue(()=>onMessage({id:i.id,timestamp:num(i.timestamp)||Date.now()/1000,push_name:i.push_name,source:s},{kind:'pending',text}));
    }
    case'contact_update':return void enqueue(async()=>{
      const a=d.action||{},j=jid(d.jid);
      if(a.lidJid&&a.pnJid)await link(a.lidJid,a.pnJid);else{await link(a.lidJid,j);await link(j,a.pnJid)}
      setBook(j,'book',a.fullName||a.firstName);
      if(a.username&&!names[canon(j)])setName(j,a.username);
    });
    case'archive_update':return void enqueue(()=>{
      const j=canon(jid(d.jid));if(!j)return;
      const c=chat(j);c.archived=!!d.action?.archived;c.archApp=true;save(j);schedule();
    });
    case'unarchive_chats_setting_update':unarchiveOnMessage=!!d.unarchive_chats;store.set('ui_flag','unarchive',pack(unarchiveOnMessage));return;
    case'mark_chat_as_read_update':return void enqueue(()=>{
      const j=canon(jid(d.jid));
      if(chats.has(j)&&d.action?.read){Object.assign(chat(j),{unread:0,ur:[]});save(j);schedule()}
    });
    case'picture_update':{const j=canon(jid(d.jid));pics.delete(j);picTried.delete(j);store.delete('ui_pic',j).then(()=>schedule(true));return}
    case'group_update':{const j=jid(d.group_jid||d.jid);client?.getGroupMetadata(j).then(g=>setName(j,g.subject)).catch(()=>{});return}
  }
}
function onMessageBatch(batch){
  try{
    const{infos,messageData,messageOffsets}=decodeMessageWireBatch(batch);
    infos.forEach((i,n)=>{
      let content;
      try{content=classify(proto.Message.decode(messageData.subarray(messageOffsets[n],messageOffsets[n+1])))}
      catch(x){console.error('mensaje ilegible',i.id,x);content={kind:'error',text:'⚠ No se pudo leer este mensaje'}}
      const info={id:i.id,timestamp:i.timestamp,push_name:i.pushName,source:{chat:i.chat,sender:i.sender,sender_alt:i.senderAlt,recipient_alt:i.recipientAlt,is_from_me:i.isFromMe,is_group:i.isGroup}};
      enqueue(()=>onMessage(info,content));
    });
  }catch(x){fail('Error al procesar mensajes',x)}
}
function onHistorySyncBatch(batch){
  let skipped=0;
  try{
    const offsets=batch.conversationOffsets||new Uint32Array([0]),data=batch.conversationData||new Uint8Array(),conversations=[];
    for(let i=0;i<offsets.length-1;i++){try{conversations.push(proto.Conversation.decode(data.subarray(offsets[i],offsets[i+1])))}catch{skipped++}}
    const rest=batch.remainderData?.byteLength?proto.HistorySync.decode(batch.remainderData):{};
    const d={pushnames:rest.pushnames,statusV3Messages:rest.statusV3Messages,phoneNumberToLidMappings:rest.phoneNumberToLidMappings,inlineContacts:rest.inlineContacts,conversations,progress:batch.progress??rest.progress,isFinalBatch:!!batch.isFinalBatch};
    enqueue(()=>onHistory(d));
  }catch(x){fail('Error al sincronizar historial',x)}
  return skipped;
}

/* ───────── Fotos de perfil ───────── */
const picTried=new Map(); // jid -> instante del último intento
const pics=new Lru(150,8<<20,u=>URL.revokeObjectURL(u),u=>!!document.querySelector(`.wa-avatar img[src="${u}"]`));
const limit=max=>{let running=0;const wait=[];const next=()=>{while(running<max&&wait.length){running++;wait.shift()().catch(()=>{}).finally(()=>{running--;next()})}};return job=>{wait.push(job);next()}};
const picQueue=limit(2);
async function pictureUrl(j,size){
  const ask=async x=>{try{return(await client.profilePictureUrl(x,size,10000))?.url}catch{}};
  let url=await ask(j);
  if(!url&&j.endsWith('@s.whatsapp.net')){const l=Object.keys(alias).find(k=>alias[k]===j);if(l)url=await ask(l)}
  if(!url&&j.endsWith('@lid')){const p=await client.pnForLid(j).catch(()=>null);if(p)url=await ask(p)}
  return url;
}
async function pictureBytes(url){const r=await http.execute(url,'GET',{},null);return r.statusCode===200&&r.body.length?r.body:null}
function loadPic(j){
  if(pics.map.has(j)||Date.now()-(picTried.get(j)||0)<600000||j==='status@broadcast')return;
  setBounded(picTried,j,Date.now(),2000);
  picQueue(async()=>{
    let row=unpack(await store.get('ui_pic',j));
    if(online&&(!row||Date.now()-row.t>(row.data?864e5:216e5))){
      const url=await pictureUrl(j,'preview');
      const data=url?await pictureBytes(url):null;
      row={t:Date.now(),data:data?b64(data):row?.data||null};
      await store.set('ui_pic',j,pack(row));
    }else if(!row){picTried.delete(j);return}
    if(row.data){const bytes=fromB64(row.data);pics.set(j,URL.createObjectURL(new Blob([bytes])),bytes.length);schedule(true)}
  });
}
const onSight=(fn)=>new IntersectionObserver(list=>{for(const e of list)if(e.isIntersecting)fn(e.target)},{rootMargin:'150px'});
const picSight=onSight(n=>loadPic(n.dataset.pic));
function avatar(j,node=el('span','wa-avatar')){
  const url=pics.get(j),key=j+'|'+(url||'')+'|'+title(j);
  if(node.dataset.key!==key){
    node.dataset.key=key;node.dataset.pic=j;
    if(url){const im=el('img');im.src=url;im.alt='';node.replaceChildren(im)}
    else{const words=title(j).replace(/[^\p{L}\p{N} ]/gu,'').trim().split(/\s+/);
      node.replaceChildren(el('span','',isGroup(j)?'👥':/^\p{L}/u.test(words[0])?words.slice(0,2).map(w=>w[0]).join('').toUpperCase():'👤'))}
  }
  if(!url){picSight.unobserve(node);picSight.observe(node)}
  node.onclick=ev=>{ev.stopPropagation();openProfile(j)};
  return node;
}

/* ───────── Visor ampliable ───────── */
const viewer=$('waImageViewer'),viewerImage=$('waViewerImage'),viewport=$('waViewerViewport');
let scale=1,panX=0,panY=0,drag=null,dragged=false,viewerUrl='',viewerTemp='',viewerTicket=0;
function transform(){viewerImage.style.transform=`translate(${panX}px,${panY}px) scale(${scale})`;$('waZoomValue').textContent=Math.round(scale*100)+'%';viewport.classList.toggle('zoomed',scale>1.01)}
function zoom(v){scale=Math.max(1,Math.min(6,Math.round(v*4)/4));if(scale===1)panX=panY=0;transform()}
function openViewer(url,name){viewerUrl=url;viewerImage.src=url;$('waViewerName').textContent=name||'Imagen';viewer.hidden=false;scale=1;panX=panY=0;transform();$('waViewerClose').focus()}
function closeViewer(){viewer.hidden=true;viewerImage.removeAttribute('src');drag=null;viewerUrl='';viewerTicket++;if(viewerTemp){URL.revokeObjectURL(viewerTemp);viewerTemp=''}}
async function openProfile(j){
  const small=pics.get(j);
  if(!small)return status('Este contacto no tiene foto disponible');
  openViewer(small,title(j));
  const ticket=++viewerTicket;
  try{
    const url=online&&await pictureUrl(j,'image'),data=url&&await pictureBytes(url);
    if(data&&ticket===viewerTicket){viewerTemp=URL.createObjectURL(new Blob([data]));viewerUrl=viewerTemp;viewerImage.src=viewerTemp}
  }catch{}
}
window.waImageViewerOpen=()=>!viewer.hidden;window.waCloseImageViewer=closeViewer;
$('waViewerClose').onclick=closeViewer;$('waZoomIn').onclick=()=>zoom(scale+.25);$('waZoomOut').onclick=()=>zoom(scale-.25);$('waZoomReset').onclick=()=>zoom(1);
viewport.addEventListener('click',ev=>{if(ev.target===viewport&&!dragged)closeViewer()});
viewport.addEventListener('wheel',ev=>{ev.preventDefault();zoom(scale+(ev.deltaY<0?.25:-.25))},{passive:false});
viewport.addEventListener('dblclick',()=>zoom(scale>1?1:2.5));
viewport.addEventListener('pointerdown',ev=>{dragged=false;if(scale<=1)return;drag={x:ev.clientX-panX,y:ev.clientY-panY};viewport.classList.add('dragging');viewport.setPointerCapture(ev.pointerId)});
viewport.addEventListener('pointermove',ev=>{if(!drag)return;dragged=true;panX=ev.clientX-drag.x;panY=ev.clientY-drag.y;transform()});
for(const n of['pointerup','pointercancel','lostpointercapture'])viewport.addEventListener(n,()=>{drag=null;viewport.classList.remove('dragging')});

/* ───────── Multimedia recibida ───────── */
const MB=1048576,PREVIEW_MAX=64*MB;
const busy=new Map(),failed=new Map(),saved=new Map(); // por clave de mensaje
const player=new Audio();let playingKey='';
const media=new Lru(40,96*MB,u=>{URL.revokeObjectURL(u);schedule()},u=>{
  if(u===viewerUrl||u===statusUrl||(u===player.src&&!player.paused))return true;
  const n=log.querySelector(`[src="${u}"]`);
  if(!n)return false;
  if(n.paused===false)return true;
  const r=n.getBoundingClientRect(),box=log.getBoundingClientRect();
  return r.bottom>box.top-300&&r.top<box.bottom+300;
});
const hosts=async force=>(await client.getMediaConn(force)).hosts.map(h=>h.hostname);
const speed=()=>{const start=performance.now();return n=>n/((performance.now()-start)/1000||1)};
function meter(k,verb){const rate=speed();return(done,total)=>{const b=busy.get(k);if(!b)return;
  b.text=`${verb} ${total?Math.min(99,Math.floor(done*100/total))+'% · ':''}${fileSize(done)||'0 B'}${total?' de '+fileSize(total):''} · ${fileSize(Math.round(rate(done)))}/s`;schedule()}}
function fetchMedia(j,m,save,auto=false){
  const k=j+'/'+m.id,md=m.md,current=busy.get(k);
  if(current){if(!auto)current.auto=false;return current.done}
  const id=++seq,entry={id,text:'En cola…',auto:auto&&!save};
  busy.set(k,entry);failed.delete(k);schedule();
  const run=async path=>{
    const list=await hosts(false);
    if(entry.cancelled)throw new Error('cancelado');
    return transfer('dl',id,{path,key:b64(md.key),sha:b64(md.sha),enc:b64(md.enc),len:md.len,type:md.k,save,name:fileName(m),hosts:list},meter(k,'Descargando'));
  };
  entry.done=(async()=>{
    try{
      if(!online)throw new Error('sin conexión');
      let r;
      try{r=await run(md.p)}catch(x){
        if(x.message!=='expired')throw x;
        entry.text='Caducado: pidiendo al teléfono que lo vuelva a subir…';schedule();
        const path=await client.requestMediaReupload(m.id,j,fromB64(b64(md.key)),m.me,(isGroup(j)||j===STATUS)&&!m.me?m.p:null);
        if(j===STATUS){md.p=path;saveStatus(m)}
        else{const next=await db.update(j,m.id,x=>({...x,md:{...x.md,p:path}}));if(next)patch(j,next)}
        r=await run(path);
      }
      if(save)setBounded(saved,k,{id,name:r.saved},500);
      else{
        const data=await(await fetch('/wa-res/'+id)).blob(),url=URL.createObjectURL(new Blob([data],{type:md.mime}));
        media.set(k,url,data.size);
        if(md.k==='audio'&&!md.secs){const probe=new Audio();probe.preload='metadata';probe.onloadedmetadata=()=>{if(isFinite(probe.duration))setBounded(durations,k,probe.duration,500);probe.removeAttribute('src');schedule()};probe.src=url}
      }
    }catch(x){if(x.message!=='cancelado')setBounded(failed,k,x.message==='expired'?'Ya no está en el servidor':x.message,500)}
    busy.delete(k);schedule();
  })();
  return entry.done;
}
function fileName(m){
  if(m.md.name)return m.md.name;
  const ext=(m.md.mime.split(';')[0].split('/')[1]||'bin').replace('jpeg','jpg').replace(/[^a-z0-9]/gi,'').slice(0,8);
  return`whatsapp-${new Date(m.t*1000).toISOString().slice(0,19).replace(/[:T]/g,'-')}.${ext}`;
}
// Precarga solo lo que está a la vista o a punto de estarlo, dos a la vez y primero lo último en aparecer.
const autoWanted=new Map(),durations=new Map();let autoRunning=0;
const autoable=m=>!!m.md.p&&(m.md.k==='audio'?m.md.len<=16*MB:(m.md.k==='image'||m.md.k==='sticker')&&m.md.len<5*MB);
const mediaSight=new IntersectionObserver(list=>{
  for(const e of list){const x=e.target.waAuto;if(!x)continue;const k=x.j+'/'+x.m.id;e.isIntersecting?setBounded(autoWanted,k,x,300):autoWanted.delete(k)}
  pump();
},{root:$('waLog'),rootMargin:'300px'});
function pump(){
  while(autoRunning<2&&autoWanted.size&&online){
    const[k,x]=[...autoWanted].at(-1);autoWanted.delete(k);
    if(media.map.has(k)||busy.has(k)||failed.has(k))continue;
    autoRunning++;
    fetchMedia(x.j,x.m,false,true).finally(()=>{autoRunning--;pump()});
  }
}
// Al salir de una conversación se cancelan las descargas que nadie pidió.
function dropAuto(){
  autoWanted.clear();mediaSight.disconnect();
  for(const e of busy.values())if(e.auto){e.cancelled=true;send('drop '+e.id)}
}

/* ───────── Reproductor de audio: uno compartido, sigue sonando al cambiar de chat ───────── */
const paintPlayers=()=>{for(const n of document.querySelectorAll('.wa-audio'))n.paint()};
for(const n of['play','pause','timeupdate','loadedmetadata','emptied'])player.addEventListener(n,paintPlayers);
player.addEventListener('ended',()=>{player.currentTime=0;paintPlayers()});
function audioView(j,m){
  const k=j+'/'+m.id,md=m.md,box=el('div','wa-audio');
  const active=()=>playingKey===k&&!!player.src;
  const total=()=>active()&&isFinite(player.duration)&&player.duration?player.duration:md.secs||durations.get(k)||0;
  const play=button('wa-play','▶',async()=>{
    if(active()){player.paused?player.play().catch(x=>fail('Audio',x)):player.pause();return}
    if(!media.get(k)){await fetchMedia(j,m,false);if(!media.get(k))return}
    playingKey=k;player.src=media.get(k);
    player.play().catch(x=>fail('No se pudo reproducir',x));
  });
  play.title='Reproducir';
  const range=el('input');range.type='range';range.min=0;range.max=1000;range.ariaLabel='Posición';
  range.oninput=()=>{if(active()&&total())player.currentTime=range.value/1000*total()};
  const time=el('small');
  box.paint=()=>{
    const on=active(),pos=on?player.currentTime:0,all=total();
    play.textContent=busy.has(k)?'…':on&&!player.paused?'⏸':'▶';
    range.value=all?Math.round(pos/all*1000):0;
    time.textContent=(on&&pos?clock(pos)+' / ':'')+clock(all);
  };
  box.append(el('span','',md.ptt?'🎤':'🎵'),play,range,time);
  box.paint();
  return box;
}
const FILE_ICON=[[/\.pdf$/i,'📕'],[/\.(docx?|odt|rtf|txt)$/i,'📘'],[/\.(xlsx?|csv|ods)$/i,'📗'],[/\.(pptx?|odp)$/i,'📙'],[/\.(zip|rar|7z|tar|gz)$/i,'🗜'],[/\.(apk|exe|msi|bat|cmd|ps1|scr|jar)$/i,'⚠']];
function mediaView(j,m){
  const k=j+'/'+m.id,md=m.md,url=media.get(k),work=busy.get(k),box=el('div','wa-media');
  const visual=md.k==='image'||md.k==='sticker'||md.k==='video';
  if(md.k==='sticker')box.classList.add('wa-sticker');
  if(md.k==='audio')box.append(audioView(j,m));
  else if(url&&(md.k==='image'||md.k==='sticker')){
    const im=el('img','wa-zoomable');im.src=url;im.alt=md.name||md.label;im.tabIndex=0;
    size(im,md);
    im.onclick=()=>openViewer(url,im.alt);im.onkeydown=e=>{if(e.key==='Enter')openViewer(url,im.alt)};
    box.append(im);
  }else if(url&&md.k==='video'){
    const video=el('video');video.src=url;video.controls=true;video.preload='metadata';size(video,md);
    box.append(video);
  }else if(visual&&md.thumb){
    const im=el('img','wa-thumb');im.src='data:image/jpeg;base64,'+md.thumb;im.alt=md.label;size(im,md);
    im.onclick=()=>md.len<=PREVIEW_MAX?fetchMedia(j,m,false):fetchMedia(j,m,true);
    box.append(im);
  }else if(md.k==='sticker')box.append(el('div','wa-sticker-wait',/was|lottie|json/.test(md.mime)?'Sticker animado no compatible':'💟'));
  if(!url&&autoable(m)&&!failed.has(k)&&j!==STATUS){box.waAuto={j,m};mediaSight.observe(box)}
  const info=[fileSize(md.len),md.secs?`${Math.floor(md.secs/60)}:${String(md.secs%60).padStart(2,'0')}`:''].filter(Boolean).join(' · ');
  const bar=el('div','wa-file');
  if(md.k==='document'){
    const name=fileName(m);
    bar.append(el('span','wa-file-icon',FILE_ICON.find(f=>f[0].test(name))?.[1]||'📄'));
    const text=el('span','wa-file-text');text.append(el('b','',name),el('small','',[name.includes('.')?name.split('.').pop().toUpperCase():'',info].filter(Boolean).join(' · ')));
    bar.append(text);
  }else if(!url&&md.k!=='audio'&&md.k!=='sticker')bar.append(el('span','wa-file-text',`${md.label}${info?' · '+info:''}`));
  const automatic=autoable(m)&&!failed.has(k);
  if(work&&!work.auto)bar.append(button('','Cancelar',()=>send('drop '+work.id)));
  else if(!md.p)bar.append(el('small','','No disponible'));
  else if(md.k==='sticker'){if(failed.has(k))bar.append(button('','Reintentar',()=>fetchMedia(j,m,false)))}
  else if(saved.has(k))bar.append(button('','Mostrar en carpeta',()=>send('show '+saved.get(k).id)));
  else{
    if(!url&&md.k!=='document'&&md.k!=='audio'&&md.len<=PREVIEW_MAX&&!automatic)bar.append(button('',failed.has(k)?'Reintentar':'Ver',()=>fetchMedia(j,m,false)));
    bar.append(button('wa-save','⬇',()=>fetchMedia(j,m,true)));
    bar.lastChild.title='Guardar en Descargas';
  }
  box.append(bar);
  if(work&&!work.auto)box.append(el('small','wa-note',work.text));
  if(failed.has(k))box.append(el('small','wa-note error','No se pudo descargar: '+failed.get(k)));
  return box;
}
// Reserva el hueco antes de cargar para que la conversación no salte.
function size(node,md){if(md.w&&md.h){const w=Math.min(260,md.w,250*md.w/md.h);node.style.width=w+'px';node.style.aspectRatio=`${md.w}/${md.h}`}}

/* ───────── Conversación: ventana de mensajes y ancla de lectura ───────── */
const log=$('waLog'),inner=$('waLogInner'),WINDOW=240,PAGE=50;
const win={jid:null,list:[],older:false,newer:false,legacy:false,loading:false};
const nodes=new Map();let pinned=true,anchor=null;
const atEnd=()=>log.scrollHeight-log.scrollTop-log.clientHeight<40;
function capture(){
  if(!log.clientHeight)return;
  const top=log.getBoundingClientRect().top;
  const n=[...inner.children].find(n=>n.dataset.id&&n.getBoundingClientRect().bottom>top);
  anchor=n?{id:n.dataset.id,off:n.getBoundingClientRect().top-top}:null;
}
function restore(){
  if(!log.clientHeight)return;
  if(pinned){log.scrollTop=log.scrollHeight;return}
  const n=anchor&&nodes.get(anchor.id)?.node;
  if(n?.isConnected)log.scrollTop+=n.getBoundingClientRect().top-log.getBoundingClientRect().top-anchor.off;
}
new ResizeObserver(restore).observe(inner);
new ResizeObserver(restore).observe(log);
log.addEventListener('scroll',()=>{
  if(!log.clientHeight)return;
  pinned=!win.newer&&atEnd();capture();
  $('waDown').hidden=pinned;
  if(log.scrollTop<250&&win.older)loadOlder();
  else if(atEnd()&&win.newer)loadNewer();
},{passive:true});
$('waDown').onclick=async()=>{pinned=true;if(win.newer)await openChat(win.jid);else restore();$('waDown').hidden=true};

async function loadOlder(){
  if(win.loading||!win.list.length)return;
  win.loading=true;const j=win.jid;
  const more=await db.page(j,{before:msgKey(j,win.list[0]),limit:PAGE});
  if(j===win.jid){
    capture();pinned=false;
    win.list=more.concat(win.list);win.older=more.length===PAGE;
    if(win.list.length>WINDOW){win.list.length=WINDOW;win.newer=true}
    renderLog();
  }
  win.loading=false;
}
async function loadNewer(){
  if(win.loading||!win.list.length)return;
  win.loading=true;const j=win.jid;
  const more=await db.page(j,{after:msgKey(j,win.list.at(-1)),limit:PAGE});
  if(j===win.jid){
    capture();
    win.list=win.list.concat(more);win.newer=more.length===PAGE;
    if(win.list.length>WINDOW){win.list.splice(0,win.list.length-WINDOW);win.older=true}
    renderLog();
  }
  win.loading=false;
}
async function reloadWindow(){
  const j=win.jid;if(!j)return;
  if(pinned||!win.list.length){const list=await db.page(j,{limit:PAGE});if(j===win.jid){win.list=list;win.older=list.length===PAGE;win.newer=false}}
  else{const first=msgKey(j,win.list[0]),count=Math.min(WINDOW,win.list.length+PAGE),older=await db.page(j,{before:first,limit:PAGE});
    const rest=await db.page(j,{after:first.slice(0,-1),limit:count});if(j===win.jid){win.list=older.concat(rest).slice(0,WINDOW);win.older=older.length===PAGE;win.newer=rest.length===count}}
  if(j===win.jid)renderLog();
}
function patch(j,m){if(j!==win.jid)return;const i=win.list.findIndex(x=>x.id===m.id);if(i>=0){win.list[i]=m;schedule()}}
function append(j,m){
  if(j!==win.jid)return;
  if(win.newer){$('waDown').hidden=false;return}
  if(m.me)pinned=true;
  let i=win.list.length;while(i&&win.list[i-1].t>m.t)i--;
  win.list.splice(i,0,m);
  m.fresh=true;
  if(win.list.length>WINDOW&&pinned){win.list.splice(0,win.list.length-WINDOW);win.older=true}
  schedule();
}
function bubble(j,m){
  if(m.kind==='system'){return el('div','wa-system',m.text+' · '+hm(m.t))}
  const p=el('div','wa-msg'+(m.me?' me':''));
  if(isGroup(j)&&!m.me&&m.v===2&&m.p&&m.p!==j)p.append(el('b','wa-sender',title(m.p)));
  if(m.md)p.append(mediaView(j,m));
  if(m.kind==='card'){const[head,...rest]=m.text.split('\n');p.append(el('b','',head),el('div','',rest.join('\n')))}
  else if(m.text)p.append(el('div',m.kind==='text'||m.kind==='media'?'wa-text':'wa-muted',m.text));
  if(m.rx&&Object.keys(m.rx).length)p.append(el('div','wa-reactions',Object.values(m.rx).join(' ')));
  const meta=el('small',m.st===3?'read':'',(m.edited?'editado · ':'')+hm(m.t)+(m.me?(m.st>1?' ✓✓':' ✓'):''));
  p.append(meta);
  return p;
}
function signature(j,m){
  const k=j+'/'+m.id;
  const work=busy.get(k);
  return JSON.stringify([m.kind,m.text,m.st,m.rx,m.edited,m.md?.p,isGroup(j)?title(m.p||''):'',m.md?[media.map.has(k),work&&(work.auto?1:work.text),failed.get(k),saved.has(k),online,durations.get(k)]:0]);
}
function renderLog(){
  const j=win.jid;
  if(!j){inner.replaceChildren();nodes.clear();return}
  const forget=n=>{for(const box of n.querySelectorAll?.('.wa-media')||[])mediaSight.unobserve(box)};
  const wanted=[];
  const keep=new Set(),extra=(id,make)=>{let e=nodes.get(id);if(!e){e={sig:'',node:make()};nodes.set(id,e)}keep.add(id);wanted.push(e.node);return e.node};
  if(!win.older&&win.list.length&&online){const oldest=win.list[0];extra('~phone',()=>button('wa-more','Pedir mensajes anteriores al teléfono',async()=>{
    try{await client.fetchMessageHistory(50,j,oldest.id,oldest.me,Math.floor(oldest.t*1000));status('Solicitado al teléfono')}catch(x){fail('No se pudo pedir el historial',x)}}))}
  const ghosts=win.list.filter(m=>m.kind==='legacy').length;
  if(ghosts)extra('~legacy'+ghosts+win.legacy,()=>button('wa-more',`${win.legacy?'Ocultar':'Mostrar'} ${ghosts} entradas sin contenido de una versión anterior`,()=>{win.legacy=!win.legacy;renderLog()}));
  let lastDay='';
  for(const m of win.list){
    if(m.kind==='legacy'&&!win.legacy)continue;
    const d=day(m.t);
    if(d!==lastDay){lastDay=d;extra('~'+d,()=>el('div','wa-day',d))}
    const sig=signature(j,m);
    let e=nodes.get(m.id);
    // No se reconstruye un reproductor en marcha.
    const playing=e?.node.querySelector?.('video')?.paused===false;
    if(!e||(e.sig!==sig&&!playing)){
      const node=bubble(j,m);node.dataset.id=m.id;
      if(m.fresh){node.classList.add('new');delete m.fresh}
      if(e){forget(e.node);e.node.replaceWith(node)}
      e={sig,node};nodes.set(m.id,e);
    }
    keep.add(m.id);wanted.push(e.node);
  }
  if(!wanted.length)extra('~empty',()=>el('div','wa-empty','Todavía no hay mensajes en esta conversación.'));
  for(const[id,e]of nodes)if(!keep.has(id)){forget(e.node);e.node.remove();nodes.delete(id)}
  reorder(inner,wanted);
  restore();
}
// Mueve solo lo necesario: los nodos que no cambian no se tocan.
function reorder(box,wanted){
  wanted.forEach((n,i)=>{if(box.children[i]!==n)box.insertBefore(n,box.children[i]||null)});
  while(box.children.length>wanted.length)box.lastChild.remove();
}

/* ───────── Lista de chats y archivados ───────── */
let showArchived=false,listLimit=80;
const rows=new Map();
function row(j){
  let r=rows.get(j);
  if(!r){
    const node=el('div','wa-row'),mid=el('span','wa-row-text'),side=el('span','wa-row-side');
    r={node,pic:el('span','wa-avatar'),name:el('b'),last:el('small'),time:el('small'),count:el('em'),sig:''};
    node.tabIndex=0;node.setAttribute('role','button');node.onclick=()=>openChat(j);node.onkeydown=e=>{if(e.key==='Enter')openChat(j)};
    mid.append(r.name,r.last);side.append(r.time,r.count);node.append(r.pic,mid,side);setBounded(rows,j,r,240,old=>old.node.remove());
  }
  const c=chats.get(j),name=title(j),sig=JSON.stringify([name,c?.preview,c?.ts,c?.unread,c?.archived]);
  avatar(j,r.pic);
  if(r.sig!==sig){
    r.sig=sig;r.name.textContent=name+($('waFind').value&&c?.archived?' · archivado':'');r.last.textContent=c?.preview||'';
    r.time.textContent=c?.ts?(Date.now()/1000-c.ts<43200?hm(c.ts):day(c.ts)):'';
    r.count.textContent=c?.unread||'';r.count.hidden=!c?.unread;
  }
  return r.node;
}
function renderList(){
  const q=$('waFind').value.trim().toLowerCase();
  const groups=statusGroups(),news=groups.filter(g=>g.unseen).length;
  $('waStatusBtn').hidden=showArchived&&!showStatuses;
  $('waStatusBtn').textContent=showStatuses?'‹ Volver a los chats':`◎ Estados${news?' · '+news+' nuevos':''}`;
  if(showStatuses){
    $('waArchive').hidden=true;
    const list=groups.filter(g=>!q||authorName(g.a).toLowerCase().includes(q)).map(statusRow);
    if(!list.length)list.push(el('p','wa-empty','No hay estados de las últimas 24 horas.'));
    reorder($('waChats'),list);return;
  }
  let all=[...chats.keys()];
  if(!showArchived)for(const k of new Set([...Object.keys(names),...Object.keys(book)]))if(canon(k)===k&&/@(s\.whatsapp\.net|lid)$/.test(k)&&!chats.has(k))all.push(k);
  const archived=all.filter(j=>chats.get(j)?.archived);
  all=q?all.filter(j=>(title(j)+j).toLowerCase().includes(q)):all.filter(j=>!!chats.get(j)?.archived===showArchived);
  all.sort((a,b)=>(chats.get(b)?.ts||0)-(chats.get(a)?.ts||0)||title(a).localeCompare(title(b)));
  const wanted=all.slice(0,listLimit).map(row);
  const n=q.replace(/\D/g,'');
  if(n.length>=8&&!all.length)wanted.push(button('wa-more','Escribir a +'+n,()=>openChat(n+'@s.whatsapp.net')));
  if(!wanted.length&&!q)wanted.push(el('p','wa-empty',showArchived?'No hay conversaciones archivadas.':'Aún no han llegado chats. Comprueba la conexión si la sincronización no comienza.'));
  reorder($('waChats'),wanted);
  const unreadArchived=archived.filter(j=>chats.get(j).unread).length;
  $('waArchive').hidden=!!q||(!showArchived&&!archived.length);
  $('waArchive').textContent=showArchived?'‹ Volver a los chats':`🗄 Archivados (${archived.length})${unreadArchived?' · '+unreadArchived+' con mensajes nuevos':''}`;
}
$('waArchive').onclick=()=>{showArchived=!showArchived;listLimit=80;$('waChats').scrollTop=0;renderList()};
$('waStatusBtn').onclick=()=>{showStatuses=!showStatuses;purgeStatuses();$('waChats').scrollTop=0;renderList()};
$('waChats').addEventListener('scroll',()=>{const b=$('waChats');if(b.scrollHeight-b.scrollTop-b.clientHeight<300&&b.children.length>=listLimit){listLimit+=80;renderList()}},{passive:true});
$('waFind').oninput=()=>{listLimit=80;renderList()};

function renderHeader(){
  const j=win.jid,c=j&&chats.get(j);
  $('waBox').classList.toggle('chatting',!!j);
  const name=$('waName');
  name.dataset.jid=j||'';
  if(name.contentEditable!=='true')name.textContent=j?title(j):'WhatsApp';
  const pic=$('waHeadPic');pic.hidden=!j;if(j)avatar(j,pic);
  const a=$('waArchiveChat');a.hidden=!j||j==='status@broadcast';
  if(c){a.title=c.archived?'Desarchivar':'Archivar';a.textContent=c.archived?'📤':'🗄'}
}
$('waArchiveChat').onclick=async()=>{
  const j=win.jid,c=chat(j),next=!c.archived;
  if(!online)return status('Sin conexión: no se puede sincronizar el archivado');
  $('waArchiveChat').disabled=true;status(next?'Archivando…':'Desarchivando…');
  try{await client.archiveChat(j,next);c.archived=next;c.archApp=true;save(j);status(next?'Chat archivado':'Chat desarchivado')}
  catch(x){fail('No se pudo sincronizar',x)}
  $('waArchiveChat').disabled=false;schedule();
};
// Doble clic en el nombre del chat abierto para ponerle un alias (vacío lo quita).
let editing=null;
const header=$('waName');
header.title='Doble clic para renombrar';
header.ondblclick=()=>{if(!header.dataset.jid)return;editing=header.dataset.jid;header.contentEditable='true';header.focus();document.getSelection().selectAllChildren(header)};
header.onkeydown=e=>{if(e.key==='Enter'){e.preventDefault();header.blur()}if(e.key==='Escape'){e.stopPropagation();editing=null;header.blur()}};
header.onblur=()=>{header.contentEditable='false';if(editing)setBook(editing,'alias',header.textContent.trim());editing=null;schedule()};

let frame=0,everything=false;
function schedule(all){everything||=all===true;frame||=requestAnimationFrame(draw)}
function draw(){
  frame=0;everything=false;
  renderHeader();
  if(win.jid)renderLog();else renderList();
  $('waBadge').textContent=[...chats.values()].reduce((a,c)=>a+(c.archived?0:c.unread||0),0)||'';
}
function markRead(){
  const j=win.jid,c=chats.get(j);
  if(!c||j==='status@broadcast'||$('wa').hidden)return;
  const list=c.ur||[];
  if(!list.length&&!c.unread)return;
  c.unread=0;c.ur=[];save(j);
  if(list.length&&online)client.readMessages(list.map(([id,p])=>({remoteJid:j,id,...(isGroup(j)?{participant:p}:{})}))).catch(()=>{});
}
new MutationObserver(()=>{if(!$('wa').hidden){markRead();schedule();requestAnimationFrame(restore)}else{stopRecording(false);closeStatus()}}).observe($('wa'),{attributes:true,attributeFilter:['hidden']});

async function openChat(j){
  if(win.jid!==j){setPending(null);stopRecording(false);dropAuto()}
  const c=chat(j);
  const list=await db.page(j,{limit:PAGE});
  nodes.clear();inner.replaceChildren();
  Object.assign(win,{jid:j,list,older:list.length===PAGE,newer:false,legacy:false,loading:false});
  pinned=true;anchor=null;$('waDown').hidden=true;
  save(j);markRead();draw();renderTransfers();$('waSend').focus();
  c.unread=0;
}
$('waBack').onclick=()=>{stopRecording(false);dropAuto();win.jid=null;win.list=[];nodes.clear();inner.replaceChildren();setPending(null);draw();renderTransfers()};

/* ───────── Envío ───────── */
const uploads=new Map();let uploading=Promise.resolve();
function kindOf(f){
  if(/^image\/(jpeg|png)$/.test(f.type)&&f.size<=16*MB)return'image';
  if(f.type==='video/mp4'&&f.size<=64*MB)return'video';
  if(f.type.startsWith('audio/')&&f.size<=16*MB)return'audio';
  return'document';
}
function queueFile(file,to,caption='',voice=null){
  if(!file||!to)return;
  if(file.size>2147483648)return status('WhatsApp no admite archivos de más de 2 GB');
  if(!file.size)return status('El archivo está vacío');
  const job={file,to,caption,voice,key:++seq,state:'En cola…'};
  uploads.set(job.key,job);renderTransfers();
  // De uno en uno: un solo temporal y un solo flujo de cifrado a la vez.
  uploading=uploading.then(()=>upload(job));
}
async function upload(job){
  if(job.cancelled)return;
  const{file,to}=job,id=++seq,kind=job.voice?'audio':kindOf(file),rate=speed();
  job.id=id;job.error=false;
  const show=(text,done,total)=>{job.state=text;job.percent=total?Math.floor(done*100/total):0;renderTransfers()};
  try{
    if(!online)throw new Error('sin conexión');
    let written=0,shown=0;
    const info=await client.encryptMediaStream(file.stream(),new WritableStream({async write(chunk){
      if(job.cancelled)throw new Error('cancelado');
      await sendChunks(id,chunk);written+=chunk.length;
      if(performance.now()-shown>250){shown=performance.now();show(`Preparando ${fileSize(written)} de ${fileSize(file.size)}`,written,file.size)}
    }}),kind);
    if(job.cancelled)throw new Error('cancelado');
    const token=b64url(info.fileEncSha256),mms=kind;
    const put=async force=>{
      const conn=await client.getMediaConn(force);
      const urls=conn.hosts.map(h=>`https://${h.hostname}/mms/${mms}/${token}?auth=${encodeURIComponent(conn.auth)}&token=${token}`);
      return transfer('up',id,{urls},(done,total)=>show(`Subiendo ${fileSize(done)} de ${fileSize(total)} · ${fileSize(Math.round(rate(done)))}/s`,done,total));
    };
    let r;
    try{r=await put(false)}catch(x){if(!/40[13]/.test(x.message))throw x;r=await put(true)}
    const mime=file.type||'application/octet-stream',cap=kind==='audio'?'':job.caption;
    const extra=kind==='audio'?job.voice||{ptt:false,seconds:await fileSeconds(file)}:{};
    const body={url:r.url,directPath:r.directPath,mediaKey:info.mediaKey,fileSha256:info.fileSha256,fileEncSha256:info.fileEncSha256,fileLength:info.fileLength,
      mimetype:job.voice?'audio/ogg; codecs=opus':mime,mediaKeyTimestamp:Math.floor(Date.now()/1000),...extra,
      ...(cap?{caption:cap}:{}),...(kind==='document'?{fileName:file.name,title:file.name}:{})};
    show('Enviando…',1,1);
    const mid=await client.sendMessageBytes(to,encodeProto('Message',{[kind+'Message']:body}));
    const content=classify({[kind+'Message']:body});
    if(file.size<=PREVIEW_MAX&&kind!=='document')media.set(to+'/'+mid,URL.createObjectURL(file),file.size);
    await sent(to,mid,content);
    uploads.delete(job.key);status('Conectado');
  }catch(x){
    send('drop '+id);
    if(job.cancelled)uploads.delete(job.key);else{job.error=true;job.state='No se envió: '+(x.message||x)}
  }
  renderTransfers();
}
function renderTransfers(){
  const list=[...uploads.values()].filter(u=>u.to===win.jid||!win.jid);
  $('waTransfers').hidden=!list.length;
  reorder($('waTransfers'),list.map(job=>{
    if(!job.node){
      const node=el('div','wa-transfer'),text=el('span','wa-file-text'),bar=el('progress');bar.max=100;
      const name=el('b','',job.file.name),state=el('small');text.append(name,state,bar);
      const retry=button('','Reintentar',()=>{job.error=false;job.state='En cola…';renderTransfers();uploading=uploading.then(()=>upload(job))});
      const cancel=button('','×',()=>{job.cancelled=true;send('drop '+job.id);if(job.error||job.state==='En cola…')uploads.delete(job.key);renderTransfers()});cancel.title='Cancelar';
      node.append(text,retry,cancel);Object.assign(job,{node,stateNode:state,bar,retry});
    }
    job.stateNode.textContent=job.state;job.bar.value=job.percent||0;job.bar.hidden=job.error;job.retry.hidden=!job.error;
    return job.node;
  }));
}
async function sent(to,id,content){
  const m=record(content,{id,t:Date.now()/1000,me:true,p:'me',st:1});
  await db.put(to,[m]);
  const c=chat(to);c.ts=m.t;c.preview=preview(content);save(to);
  append(to,m);schedule();
}
let pending=null,pendingUrl='';
function setPending(file){
  if(pendingUrl){URL.revokeObjectURL(pendingUrl);pendingUrl=''}
  pending=file||null;const box=$('waAttachPreview'),thumb=$('waAttachThumb');
  box.hidden=!pending;$('waSendFile').hidden=!pending;$('waMic').hidden=!!pending;
  $('waSend').placeholder=pending?'Añade un mensaje (opcional)':'Escribe un mensaje';
  thumb.hidden=true;thumb.removeAttribute('src');
  if(!pending)return;
  $('waAttachName').textContent=`${pending.name||'Adjunto'} · ${fileSize(pending.size)}`;
  if(pending.type.startsWith('image/')&&pending.size<20*MB){pendingUrl=URL.createObjectURL(pending);thumb.src=pendingUrl;thumb.hidden=false}
  $('waSend').focus();
}
function sendPending(){if(!pending||!win.jid)return;const f=pending,cap=$('waSend').value.trim();$('waSend').value='';setPending(null);queueFile(f,win.jid,cap)}
$('waAttachRemove').onclick=()=>setPending(null);
$('waSendFile').onclick=sendPending;
$('waClip').onclick=()=>$('waFile').click();
$('waFile').onchange=e=>{const files=[...e.target.files];e.target.value='';if(files.length===1)setPending(files[0]);else for(const f of files)queueFile(f,win.jid)};
$('waBox').addEventListener('dragover',e=>{if(win.jid&&e.dataTransfer?.types.includes('Files'))e.preventDefault()});
$('waBox').addEventListener('drop',e=>{const files=[...e.dataTransfer?.files||[]];if(!win.jid||!files.length)return;e.preventDefault();if(files.length===1)setPending(files[0]);else for(const f of files)queueFile(f,win.jid)});
$('waSend').addEventListener('paste',ev=>{
  const items=Array.from(ev.clipboardData?.items||[]);
  const file=items.find(i=>i.kind==='file'&&i.type.startsWith('image/'))?.getAsFile()||Array.from(ev.clipboardData?.files||[]).find(f=>f.type.startsWith('image/'));
  if(!file||!win.jid)return;
  ev.preventDefault();
  const ext=(file.type.split('/')[1]||'png').replace('jpeg','jpg').replace(/[^a-z0-9]/gi,'')||'png';
  setPending(new File([file],`captura-${Date.now()}.${ext}`,{type:file.type||'image/png'}));
  status('Captura adjunta · lista para enviar');
});
$('waSend').onkeydown=async ev=>{
  if(ev.key!=='Enter'||ev.isComposing||!win.jid)return;
  ev.preventDefault();
  if(pending)return sendPending();
  const text=ev.target.value.trim(),to=win.jid;
  if(!text)return;
  ev.target.value='';
  try{const id=await client.sendMessageBytes(to,encodeProto('Message',{conversation:text}));pinned=true;await sent(to,id,{kind:'text',text})}
  catch(x){ev.target.value=text;fail('No se envió',x)}
};
function fileSeconds(file){
  return new Promise(done=>{
    const a=new Audio(),url=URL.createObjectURL(file),end=v=>{clearTimeout(timer);a.removeAttribute('src');URL.revokeObjectURL(url);done(v)};
    const timer=setTimeout(()=>end(0),4000);
    a.onloadedmetadata=()=>end(isFinite(a.duration)?Math.round(a.duration):0);a.onerror=()=>end(0);a.preload='metadata';a.src=url;
  });
}
let rec=null,recStarting=false;
function recUi(on){$('waRec').hidden=!on;$('waMic').textContent=on?'⏹':'🎤';$('waMic').title=on?'Detener y enviar':'Grabar nota de voz'}
const release=r=>{clearInterval(r.timer);r.stream.getTracks().forEach(t=>t.stop())};
async function startRecording(){
  if(rec||recStarting||!win.jid)return;
  recStarting=true;const to=win.jid;let stream;
  try{
    stream=await navigator.mediaDevices.getUserMedia({audio:{channelCount:1,echoCancellation:true,noiseSuppression:true}});
    const type=['audio/webm;codecs=opus','audio/ogg;codecs=opus'].find(t=>MediaRecorder.isTypeSupported(t));
    if(!type)throw new Error('este equipo no puede grabar en Opus');
    if(win.jid!==to||$('wa').hidden){stream.getTracks().forEach(t=>t.stop());return}
    const r={recorder:new MediaRecorder(stream,{mimeType:type,audioBitsPerSecond:32000}),stream,to,parts:[],start:performance.now()};
    r.recorder.ondataavailable=e=>{if(e.data.size)r.parts.push(e.data)};
    r.recorder.onerror=e=>{fail('Grabación',e.error||e);stopRecording(false)};
    r.recorder.onstop=()=>finishRecording(r);
    r.recorder.start(1000);
    rec=r;
    const tick=()=>$('waRecTime').textContent=clock((performance.now()-r.start)/1000-.5);
    tick();r.timer=setInterval(tick,250);recUi(true);
  }catch(x){stream?.getTracks().forEach(t=>t.stop());fail('Micrófono',x)}
  finally{recStarting=false}
}
function stopRecording(send){
  const r=rec;
  if(!r)return;
  rec=null;r.send=send;r.ms=performance.now()-r.start;recUi(false);
  // stop() entrega el último dataavailable antes de onstop.
  if(r.recorder.state!=='inactive')r.recorder.stop();else finishRecording(r);
}
async function finishRecording(r){
  if(r.done)return;r.done=true;
  release(r);
  if(rec===r){rec=null;recUi(false);status('La grabación se interrumpió y no se envió')}
  const parts=r.parts;r.parts=[];
  if(!r.send)return;
  try{
    const blob=new Blob(parts,{type:r.recorder.mimeType});
    if(!blob.size)throw new Error('la grabación está vacía');
    let ogg=new Uint8Array(await blob.arrayBuffer()),seconds=r.ms/1000;
    if(!(ogg[0]===79&&ogg[1]===103&&ogg[2]===103&&ogg[3]===83))({ogg,seconds}=webmToOgg(ogg));
    if(!(seconds>=.6))throw new Error('demasiado corta');
    let wave;
    // 8 kHz mono basta para dibujar la forma de onda y gasta poca memoria.
    try{wave=waveform((await new OfflineAudioContext(1,1,8000).decodeAudioData(ogg.slice().buffer)).getChannelData(0))}catch(x){console.warn('sin forma de onda',x)}
    queueFile(new File([ogg],'nota-de-voz.ogg',{type:'audio/ogg; codecs=opus'}),r.to,'',{ptt:true,seconds:Math.max(1,Math.round(seconds)),...(wave?{waveform:wave}:{})});
  }catch(x){fail('Nota de voz no enviada',x)}
}
$('waMic').onclick=()=>rec?stopRecording(true):startRecording();
$('waRecSend').onclick=()=>stopRecording(true);
$('waRecCancel').onclick=()=>stopRecording(false);

/* ───────── Estados: se guardan aparte, se agrupan por autor y caducan a las 24 h ───────── */
const alive=x=>Date.now()/1000-x.t<86400;
function saveStatus(x){return store.set('ui_status',x.id,pack(x))}
function addStatus(x){
  if(!alive(x))return;
  const old=statuses.get(x.id);
  if(old&&old.kind!=='pending')return;
  statuses.set(x.id,x);saveStatus(x);schedule();
}
function historyStatus(w){
  if(!w?.key?.id)return;
  const c=classifyWeb(w),me=!!w.key.fromMe;
  if(!c||c.event||c.kind==='system')return;
  addStatus(record(c,{id:w.key.id,t:num(w.messageTimestamp),me,p:me?'me':canon(jid(w.key.participant||w.participant))||'?',st:1}));
}
function dropStatus(id){if(statuses.delete(id)){store.delete('ui_status',id);media.delete(STATUS+'/'+id);schedule()}}
function purgeStatuses(){for(const[id,x]of statuses)if(!alive(x))dropStatus(id)}
const authorName=a=>a==='me'?'Mi estado':a==='?'?'Autor desconocido':title(a);
function statusGroups(){
  const groups=new Map();
  for(const x of statuses.values()){
    if(!alive(x)||x.kind==='legacy')continue;
    const a=x.me?'me':canon(x.p);
    (groups.get(a)||groups.set(a,[]).get(a)).push(x);
  }
  return[...groups].map(([a,list])=>{list.sort((x,y)=>x.t-y.t);return{a,list,t:list.at(-1).t,unseen:a!=='me'&&list.some(x=>!x.seen)}})
    .sort((x,y)=>(y.a==='me')-(x.a==='me')||y.unseen-x.unseen||y.t-x.t);
}
function statusRow(g){
  let r=statusRows.get(g.a);
  if(!r){
    const node=el('div','wa-row'),mid=el('span','wa-row-text');
    r={node,pic:el('span','wa-avatar'),name:el('b'),info:el('small')};
    node.tabIndex=0;node.setAttribute('role','button');node.onclick=()=>openStatus(g.a);node.onkeydown=e=>{if(e.key==='Enter')openStatus(g.a)};
    mid.append(r.name,r.info);node.append(r.pic,mid);setBounded(statusRows,g.a,r,300);
  }
  if(g.a==='me'||g.a==='?')r.pic.textContent='👤';else avatar(g.a,r.pic);
  r.pic.onclick=null;
  r.pic.classList.toggle('unseen',g.unseen);
  r.name.textContent=authorName(g.a);
  r.info.textContent=`${g.list.length} ${g.list.length===1?'publicación':'publicaciones'} · ${hm(g.t)}`;
  return r.node;
}
const statusBox=$('waStatusView'),statusBody=$('waStatusBody');
let viewing=null,statusTimer=0;
function openStatus(a){
  const list=statusGroups().find(g=>g.a===a)?.list;
  if(!list)return;
  viewing={a,ids:list.map(x=>x.id),i:Math.max(0,list.findIndex(x=>!x.seen))};
  statusBox.hidden=false;statusBox.focus();showStatus();
}
function closeStatus(){
  if(!viewing)return false;
  viewing=null;statusUrl='';clearTimeout(statusTimer);statusBody.replaceChildren();statusBox.hidden=true;schedule();
  return true;
}
function stepStatus(d){
  if(!viewing)return;
  if(viewing.i+d>=viewing.ids.length)return closeStatus();
  viewing.i=Math.max(0,viewing.i+d);showStatus();
}
function showStatus(){
  const x=statuses.get(viewing.ids[viewing.i]);
  if(!x||!alive(x))return closeStatus();
  clearTimeout(statusTimer);statusUrl='';
  const{a,i,ids}=viewing,md=x.md,k=STATUS+'/'+x.id;
  const bars=ids.map((_,n)=>el('i',n<i?'done':''));
  $('waStatusBars').replaceChildren(...bars);
  const pic=$('waStatusPic');
  if(a==='me'||a==='?')pic.textContent='👤';else{avatar(a,pic);pic.onclick=null}
  $('waStatusName').textContent=authorName(a);
  $('waStatusTime').textContent=`${day(x.t)} · ${hm(x.t)} · ${i+1} de ${ids.length}`;
  const advance=()=>{bars[i].className='run';statusTimer=setTimeout(()=>stepStatus(1),6000)};
  if(!x.seen&&!x.me){x.seen=true;saveStatus(x)}
  if(!md){
    const text=el('div','wa-status-text',x.text);text.style.background=x.bg||'#3b2a45';
    statusBody.replaceChildren(text);return advance();
  }
  const caption=el('div','wa-status-caption',x.text),url=media.get(k),id=x.id;
  const current=()=>viewing&&viewing.ids[viewing.i]===id;
  if(md.k==='audio'){statusBody.replaceChildren(audioView(STATUS,x),caption);return}
  if(url){
    statusUrl=url;
    if(md.k==='video'){
      const video=el('video');video.src=url;video.controls=true;video.autoplay=true;video.muted=true;
      video.onended=()=>stepStatus(1);statusBody.replaceChildren(video,caption);return;
    }
    const im=el('img');im.src=url;im.alt=md.label;statusBody.replaceChildren(im,caption);return advance();
  }
  const wait=el('div','wa-muted',failed.get(k)?'No se pudo cargar: '+failed.get(k):md.len>PREVIEW_MAX?'Demasiado grande para verlo aquí.':!online?'Sin conexión.':'Cargando…');
  statusBody.replaceChildren(wait,caption);
  if(md.thumb){const im=el('img','wa-thumb');im.src='data:image/jpeg;base64,'+md.thumb;statusBody.prepend(im)}
  if(!failed.has(k)&&online&&md.len<=PREVIEW_MAX)fetchMedia(STATUS,x,false).then(()=>{if(current()&&(media.map.has(k)||failed.has(k)))showStatus()});
}
$('waStatusClose').onclick=closeStatus;$('waStatusPrev').onclick=()=>stepStatus(-1);$('waStatusNext').onclick=()=>stepStatus(1);
statusBox.onkeydown=e=>{if(e.key==='Escape'){e.preventDefault();e.stopPropagation();closeStatus()}else if(e.key==='ArrowLeft')stepStatus(-1);else if(e.key==='ArrowRight')stepStatus(1)};
window.waStatusClose=closeStatus;

/* ───────── Sesión ───────── */
async function wipe(){
  chats.clear();dirty.clear();win.jid=null;media.clear();pics.clear();
  closeStatus();statuses.clear();player.pause();
  for(const o of[names,alias,book])for(const k in o)delete o[k];
  delete localStorage.waNames;
  await db.tx('readwrite',o=>{o.clear()});
  schedule();
}
const dialog=$('waConfirm'),cancelButton=$('waConfirmCancel'),okButton=$('waConfirmOk');
function cancelDialog(){
  if(dialog.hidden||okButton.disabled||$('wa').hidden)return false;
  dialog.hidden=true;return true;
}
window.waDialogCancel=cancelDialog;
// Solo «Cerrar sesión» desvincula: ni Escape, ni un clic fuera, ni cambiar de panel.
$('waLogout').onclick=()=>{okButton.disabled=cancelButton.disabled=false;dialog.hidden=false;cancelButton.focus()};
cancelButton.onclick=()=>{cancelDialog();$('waLogout').focus()};
dialog.onkeydown=e=>{
  e.stopPropagation();
  if(e.key==='Escape'){e.preventDefault();cancelDialog()}
  else if(e.key==='Tab'){e.preventDefault();(document.activeElement===cancelButton?okButton:cancelButton).focus()}
};
okButton.onclick=async()=>{
  if(okButton.disabled)return;
  okButton.disabled=cancelButton.disabled=true;
  status('Cerrando sesión…');
  await Promise.race([client.logout().catch(()=>{}),new Promise(r=>setTimeout(r,5000))]);
  await wipe();linked(true);location.reload();
};
// Diagnóstico de memoria para medir en Windows (ver medicion/LEEME).
window.waStats=async()=>({wasmBytes:getWasmMemoryBytes(),chats:chats.size,domNodes:inner.children.length,messagesInMemory:win.list.length,
  mediaItems:media.map.size,mediaBytes:media.bytes,pictures:pics.map.size,pictureBytes:pics.bytes,transfers:xfers.size,
  waits:waits.size,acks:acks.size,pendingUploads:uploads.size,failedEntries:failed.size,savedEntries:saved.size,
  durationEntries:durations.size,pictureAttempts:picTried.size,statusEntries:statuses.size,statusRows:statusRows.size,
  activeAutoLoads:autoRunning,queuedAutoLoads:autoWanted.size,core:await client?.getMemoryDiagnostics()});

/* ───────── Arranque ───────── */
for(const k of await store.listKeys('ui_names')){const raw=new TextDecoder().decode(await store.get('ui_names',k));names[k]=raw.startsWith('"')?JSON.parse(raw):raw}
for(const k of await store.listKeys('ui_alias'))alias[k]=new TextDecoder().decode(await store.get('ui_alias',k));
for(const k of await store.listKeys('ui_book'))book[k]=unpack(await store.get('ui_book',k));
// Nombres de agenda y alias que 0.9.2 guardaba en localStorage.
try{for(const[j,v]of Object.entries(JSON.parse(localStorage.waNames||'{}'))){if(v.alias)setBook(j,'alias',v.alias);if(v.book)setBook(j,'book',v.book)}delete localStorage.waNames}catch{}
for(const k of await store.listKeys('ui_chats')){
  const c={name:'',unread:0,ts:0,preview:'',archived:false,ur:[],msgs:[],...unpack(await store.get('ui_chats',k))};
  chats.set(k,c);
  if(await db.migrate(k,c))await store.set('ui_chats',k,pack(c));
}
unarchiveOnMessage=!!unpack(await store.get('ui_flag','unarchive'));
// Versiones anteriores guardaban los estados como un chat: se copian, se comprueba y solo entonces se quitan.
{
  const old=await db.page(STATUS,{limit:100000});
  for(const m of old)if(!await store.get('ui_status',m.id))await store.set('ui_status',m.id,pack({v:2,id:m.id,t:m.t,me:!!m.me,p:m.me?'me':m.p&&m.p!==STATUS?m.p:'?',kind:m.kind,text:m.text,...(m.md?{md:m.md}:{})}));
  const copied=new Set(await store.listKeys('ui_status'));
  if((old.length||chats.has(STATUS))&&old.every(m=>copied.has(m.id))){
    await db.tx('readwrite',o=>{o.delete(db.range('ui_msg',STATUS+'\u0001'));o.delete(db.range('ui_mid',STATUS+'\u0001'));o.delete(db.K('ui_chats',STATUS))});
    chats.delete(STATUS);
  }
  for(const k of copied)statuses.set(k,unpack(await store.get('ui_status',k)));
  purgeStatuses();
}
for(const[l,p]of Object.entries(alias))await link(l,p);
// Una sola vez: 0.9.2 descartaba el estado de archivado. Se olvida la versión de esa
// colección para que WhatsApp la reenvíe completa en su próxima sincronización.
if(!await store.get('ui_flag','archive-resync')){
  await db.tx('readwrite',o=>{o.delete(db.K('sync_version','regular_low'));o.delete(db.range('mutation_mac','regular_low:'))});
  await store.set('ui_flag','archive-resync',pack(1));
}
draw();
initWasmEngine();delete globalThis.__wasm;
status('Conectando…');
client=await createWhatsAppClient(transport,http,{onEvent,onMessageBatch,onHistorySyncBatch},store,null,null,null,null,{presencePolicy:'manual'});
client.run();
