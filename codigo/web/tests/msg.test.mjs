// Mensajes reales codificados y decodificados con el Protobuf del bridge 0.28.3.
import test from'node:test';
import assert from'node:assert/strict';
import{encodeProto,proto,initWasmEngine}from'@oxidezap/whatsapp-rust-bridge';
import{classify,classifyWeb,preview,jid,isLegacyGhost,Lru}from'../msg.js';
initWasmEngine();
const wire=o=>proto.Message.decode(encodeProto('Message',o));
const c=o=>classify(wire(o));
const media={directPath:'/v/t62/x',mediaKey:new Uint8Array(32).fill(1),fileSha256:new Uint8Array(32).fill(2),fileEncSha256:new Uint8Array(32).fill(3),fileLength:1234};

test('lo que antes salía como «Mensaje» ya no crea burbujas',()=>{
  assert.equal(c({senderKeyDistributionMessage:{groupId:'1@g.us'}}),null);
  assert.equal(c({senderKeyDistributionMessage:{groupId:'1@g.us'},messageContextInfo:{}}),null);
  assert.equal(c({protocolMessage:{type:5}}),null);
  assert.equal(c({keepInChatMessage:{}}),null);
  assert.equal(c({pinInChatMessage:{}}),null);
});
test('la clave de grupo no oculta el texto que viaja con ella',()=>{
  assert.deepEqual(c({senderKeyDistributionMessage:{groupId:'1@g.us'},conversation:'hola'}),{kind:'text',text:'hola'});
});
test('el texto literal «Mensaje» escrito por un contacto se conserva',()=>{
  assert.equal(c({conversation:'Mensaje'}).text,'Mensaje');
});
test('cada tipo multimedia tiene su representación, también dentro de sobres',()=>{
  for(const[f,k]of[['imageMessage','image'],['videoMessage','video'],['audioMessage','audio'],['documentMessage','document'],['stickerMessage','sticker'],['ptvMessage','video']]){
    const r=c({[f]:media});
    assert.equal(r.kind,'media',f);assert.equal(r.md.k,k);assert.equal(r.md.len,1234);assert.ok(preview(r));
    for(const env of['ephemeralMessage','documentWithCaptionMessage'])assert.equal(c({[env]:{message:{[f]:media}}}).md.k,k,env+f);
  }
  assert.equal(c({documentMessage:{...media,fileName:'a.pdf'}}).md.name,'a.pdf');
  assert.equal(c({deviceSentMessage:{destinationJid:'1@s.whatsapp.net',message:{conversation:'desde el móvil'}}}).text,'desde el móvil');
});
test('ver una vez no se descarga',()=>{
  const r=c({viewOnceMessageV2:{message:{imageMessage:media}}});
  assert.equal(r.kind,'notice');assert.equal(r.md,undefined);
});
test('eliminar, editar y reaccionar modifican otro mensaje',()=>{
  assert.deepEqual(c({protocolMessage:{type:0,key:{id:'A'}}}),{event:'revoke',target:'A'});
  assert.deepEqual(c({protocolMessage:{type:14,key:{id:'A'},editedMessage:{conversation:'nuevo'}}}),{event:'edit',target:'A',text:'nuevo'});
  assert.deepEqual(c({reactionMessage:{key:{id:'A'},text:'👍'}}),{event:'reaction',target:'A',emoji:'👍'});
});
test('avisos de sistema, pendientes y contenido no compatible',()=>{
  assert.equal(classifyWeb({messageStubType:2}).kind,'pending');
  assert.equal(classifyWeb({messageStubType:1}).kind,'deleted');
  assert.equal(classifyWeb({messageStubType:27}).kind,'system');
  assert.equal(classifyWeb({messageStubType:39}),null);
  assert.equal(c({invoiceMessage:{note:'x'}}).text,'Contenido no compatible');
  assert.equal(c({}),null);
});
test('JID como objeto (eventos) o texto (lotes)',()=>{
  assert.equal(jid({user:'521',server:'s.whatsapp.net',device:3}),'521@s.whatsapp.net');
  assert.equal(jid('521:3@s.whatsapp.net'),'521@s.whatsapp.net');
  assert.equal(jid(undefined),'');
});
test('historial: el archivado ausente no se confunde con «no archivado»',()=>{
  const sin=proto.Conversation.decode(encodeProto('Conversation',{id:'1@s.whatsapp.net'}));
  const con=proto.Conversation.decode(encodeProto('Conversation',{id:'1@s.whatsapp.net',archived:true}));
  assert.equal(Object.hasOwn(sin,'archived'),false);
  assert.equal(Object.hasOwn(sin,'unreadCount'),false);
  assert.equal(con.archived,true);
});
test('las burbujas fantasma antiguas se apartan sin borrar mensajes reales',()=>{
  assert.ok(isLegacyGhost({text:'Mensaje'}));
  assert.ok(isLegacyGhost({text:'Ana: Mensaje'}));
  assert.ok(!isLegacyGhost({text:'Mensaje para ti'}));
  assert.ok(!isLegacyGhost({text:'Mensaje',md:{}}));
});
test('la caché libera por cantidad y bytes, salvo lo que está en uso',()=>{
  const freed=[];
  const l=new Lru(3,100,v=>freed.push(v),v=>v==='a');
  for(const v of'abcdef')l.set(v,v,30);
  assert.ok(l.map.size<=3&&l.bytes<=100);
  assert.ok(l.map.has('a')&&!freed.includes('a'));
  l.clear();assert.equal(l.bytes,0);assert.equal(freed.length,6);
});
