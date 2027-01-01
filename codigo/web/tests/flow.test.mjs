// El panel completo sobre un DOM simulado y un bridge falso: arranque desde datos 0.9.2,
// eventos, apertura de chats, archivado y envío.
import test from'node:test';
import assert from'node:assert/strict';
import{readFileSync}from'node:fs';
import{fileURLToPath}from'node:url';
import{build}from'esbuild';
import{JSDOM}from'jsdom';
import'fake-indexeddb/auto';
const at=p=>fileURLToPath(new URL(p,import.meta.url));
const wait=(ms=250)=>new Promise(r=>setTimeout(r,ms));

test('flujo completo del panel',async()=>{
  const enc=v=>new TextEncoder().encode(typeof v==='string'?v:JSON.stringify(v));
  // Datos tal como los dejaba la 0.9.2.
  await new Promise(ok=>{const r=indexedDB.open('fortune-wa',1);r.onupgradeneeded=()=>r.result.createObjectStore('kv');r.onsuccess=()=>{
    const t=r.result.transaction('kv','readwrite');
    t.objectStore('kv').put(enc({name:'Ana',unread:0,ts:100,msgs:[{id:'a',text:'hola',t:99,me:false},{id:'b',text:'Mensaje',t:100,me:false}]}),['ui_chats','1@s.whatsapp.net']);
    t.oncomplete=()=>{r.result.close();ok()}}});
  const html=readFileSync(at('../../src/ui.html'),'utf8').replace(/<script[\s\S]*?<\/script>/g,'');
  const{window}=new JSDOM(html,{url:'http://fortune.localhost/'});
  const sent=[],errors=[],calls=[];
  const seen=class{observe(){}unobserve(){}disconnect(){}};
  Object.assign(globalThis,{window,document:window.document,localStorage:window.localStorage,MutationObserver:window.MutationObserver,Audio:window.Audio,
    IntersectionObserver:seen,ResizeObserver:seen,requestAnimationFrame:f=>setTimeout(f,5),addEventListener:()=>{},ipc:{postMessage:m=>sent.push(m)}});
  const realError=console.error;console.error=(...a)=>errors.push(a.join(' '));
  let handlers;
  globalThis.__fake={async create(_t,_h,h){handlers=h;return{run(){},groupFetchAllParticipating:async()=>({}),readMessages:async()=>{},
    profilePictureUrl:async()=>null,pnForLid:async()=>null,getMemoryDiagnostics:async()=>({}),
    archiveChat:async(j,v)=>calls.push(['archive',j,v]),logout:async()=>calls.push(['logout']),sendMessageBytes:async()=>'sent1'}}};
  const out=await build({absWorkingDir:at('..'),entryPoints:['wa.js'],bundle:true,format:'esm',platform:'browser',write:false,logLevel:'error',
    plugins:[{name:'fake',setup(b){
      b.onResolve({filter:/^@oxidezap/},()=>({path:'f',namespace:'f'}));
      b.onLoad({filter:/.*/,namespace:'f'},()=>({contents:`export const initWasmEngine=()=>{},getWasmMemoryBytes=()=>0,decodeMessageWireBatch=()=>{},proto={},encodeProto=()=>new Uint8Array();export const createWhatsAppClient=(...a)=>globalThis.__fake.create(...a)`}))}}]});
  await import('data:text/javascript;base64,'+Buffer.from(out.outputFiles[0].text).toString('base64'));
  await wait();
  const $=id=>window.document.getElementById(id),rows=()=>$('waChats').querySelectorAll('.wa-row');
  const ev=(type,data)=>handlers.onEvent({type,data}),J=user=>({user,server:'s.whatsapp.net',device:0});
  assert.equal(rows().length,1,'chat migrado');
  ev('connected',{});await wait();

  rows()[0].click();await wait();
  assert.equal($('waName').textContent,'Ana');
  assert.match($('waLogInner').textContent,/hola/);
  assert.match($('waLogInner').textContent,/Mostrar 1 entradas/);
  assert.equal($('waLogInner').querySelectorAll('.wa-msg').length,1,'la burbuja fantasma queda apartada');

  const info=(id,extra={})=>({id,timestamp:200,push_name:'Ana',source:{chat:J('1'),sender:J('1'),is_from_me:false,is_group:false,...extra}});
  ev('message',{info:info('c'),message:{documentMessage:{fileName:'informe.pdf',fileLength:2048,directPath:'/x'}}});
  ev('message',{info:info('c2'),message:{senderKeyDistributionMessage:{}}});
  await wait();
  assert.match($('waLogInner').textContent,/informe\.pdf/);
  assert.equal($('waLogInner').querySelectorAll('.wa-msg').length,2);

  ev('contact_update',{jid:J('1'),action:{fullName:'Ana Agenda'}});await wait();
  assert.equal($('waName').textContent,'Ana Agenda');

  $('waSend').value='respuesta';
  await $('waSend').onkeydown({key:'Enter',preventDefault(){},target:$('waSend')});await wait();
  assert.match($('waLogInner').textContent,/respuesta/);
  ev('receipt',{type:'Read',source:{chat:J('1')},message_ids:['sent1']});await wait();
  assert.ok($('waLogInner').querySelector('small.read'),'confirmación de lectura');

  await $('waArchiveChat').onclick();await wait();
  assert.deepEqual(calls.at(-1),['archive','1@s.whatsapp.net',true]);
  $('waBack').click();await wait();
  assert.equal(rows().length,0);
  assert.match($('waArchive').textContent,/Archivados \(1\)/);
  ev('message',{info:{...info('d'),timestamp:400},message:{conversation:'nuevo'}});await wait();
  assert.equal(rows().length,0,'sigue archivado al recibir');
  assert.match($('waArchive').textContent,/mensajes nuevos/);
  $('waArchive').click();await wait();assert.equal(rows().length,1);
  rows()[0].click();await wait();assert.match($('waLogInner').textContent,/nuevo/);
  ev('archive_update',{jid:J('1'),action:{archived:false}});await wait();
  $('waBack').click();await wait();$('waArchive').click();await wait();
  assert.equal(rows().length,1,'vuelve a la lista principal');

  // Estados: fuera de los chats, agrupados por autor.
  const status=(id,user,text)=>ev('message',{info:{id,timestamp:Date.now()/1000,push_name:'P'+user,source:{chat:'status@broadcast',sender:J(user),is_from_me:false,is_group:false}},message:{extendedTextMessage:{text,backgroundArgb:0xff112233}}});
  status('s1','7','uno');status('s2','7','dos');status('s3','8','tres');await wait();
  assert.doesNotMatch($('waChats').textContent,/uno|dos|tres|Estados/,'los estados no son un chat');
  assert.match($('waStatusBtn').textContent,/2 nuevos/);
  $('waStatusBtn').click();await wait();
  assert.equal(rows().length,2,'una fila por autor');
  assert.match($('waChats').textContent,/P7/);assert.match($('waChats').textContent,/2 publicaciones/);
  [...rows()].find(r=>r.textContent.includes('P7')).click();await wait();
  assert.equal($('waStatusView').hidden,false);
  assert.equal($('waStatusBody').textContent,'uno');assert.equal($('waStatusBars').children.length,2);
  assert.match($('waStatusBody').innerHTML,/17, 34, 51|#112233/);
  $('waStatusNext').click();assert.equal($('waStatusBody').textContent,'dos');
  $('waStatusNext').click();assert.equal($('waStatusView').hidden,true);
  $('waStatusBtn').click();await wait();

  // Cerrar sesión: nada ocurre sin confirmar.
  $('wa').hidden=false;
  $('waLogout').click();
  assert.equal($('waConfirm').hidden,false);assert.equal(window.document.activeElement,$('waConfirmCancel'));
  $('waConfirm').click();assert.equal($('waConfirm').hidden,false,'clic fuera no cierra ni confirma');
  $('waConfirm').onkeydown({key:'Escape',preventDefault(){},stopPropagation(){}});
  assert.equal($('waConfirm').hidden,true);
  $('waLogout').click();$('waConfirmCancel').click();
  assert.ok(!calls.some(c=>c[0]==='logout'));

  console.error=realError;
  assert.deepEqual(errors,[]);
});
