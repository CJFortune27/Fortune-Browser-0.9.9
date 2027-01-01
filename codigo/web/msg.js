// Interpretación pura de mensajes de WhatsApp (sin DOM): la usan wa.js y las pruebas.

// Claves que acompañan a un mensaje pero no son contenido visible.
// Antes acababan como burbujas «Mensaje» (sobre todo la clave de grupo).
const SILENT=new Set(['messageContextInfo','senderKeyDistributionMessage','fastRatchetKeySenderKeyDistributionMessage',
  'protocolMessage','reactionMessage','encReactionMessage','pollUpdateMessage','keepInChatMessage','pinInChatMessage',
  'encCommentMessage','encEventResponseMessage','secretEncryptedMessage','stickerSyncRmrMessage','messageHistoryBundle',
  'messageHistoryNotice','albumMessage','deviceSentMessage','chat']);
const MEDIA={imageMessage:['image','Foto'],videoMessage:['video','Video'],ptvMessage:['video','Videomensaje'],
  audioMessage:['audio','Audio'],documentMessage:['document','Documento'],stickerMessage:['sticker','Sticker']};
const ICON={image:'📷',video:'🎥',audio:'🎤',document:'📄',sticker:'💟'};
const LABEL_PTT='Nota de voz';

export const num=v=>Number(typeof v==='object'&&v?(v.toNumber?.()??(v.high||0)*4294967296+(v.low>>>0)):v)||0;
export const b64=v=>{if(!v)return'';if(typeof v==='string')return v;let s='';const a=v instanceof Uint8Array?v:Uint8Array.from(v);
  for(let i=0;i<a.length;i+=32768)s+=String.fromCharCode.apply(null,a.subarray(i,i+32768));return btoa(s)};

// Los eventos traen el JID como {user,server,...}; los lotes, como texto. Sin sufijo de dispositivo.
export function jid(v){
  if(!v)return'';
  if(typeof v==='object')return v.user!=null&&v.server?(v.user?v.user+'@':'')+v.server:'';
  return String(v).replace(/:\d+(?=@)/,'');
}

// Quita sobres (temporal, ver una vez, documento con leyenda, editado, enviado desde otro dispositivo…).
export function unwrap(m){
  let once=false;
  for(let depth=0;m&&depth<8;depth++){
    let inner=null;
    for(const k of Object.keys(m)){const v=m[k];if(v&&typeof v==='object'&&v.message&&typeof v.message==='object'){inner=v.message;if(k.startsWith('viewOnce'))once=true;break}}
    if(!inner)break;
    m=inner;
  }
  return{m:m||{},once};
}

const present=(m,k)=>m[k]!=null&&m[k]!=='';
const joined=(...parts)=>parts.filter(Boolean).join('\n');

/** Devuelve null si no debe haber burbuja, {event} si modifica otro mensaje, o {kind,text,md}. */
export function classify(message){
  if(!message)return null;
  const{m,once}=unwrap(message);
  const p=m.protocolMessage;
  if(p){
    const type=num(p.type),target=p.key?.id;
    if(type===0&&target)return{event:'revoke',target};
    if(type===14&&target){const c=classify(p.editedMessage);return c?.text!=null?{event:'edit',target,text:c.text}:null}
  }
  const r=m.reactionMessage;
  if(r)return r.key?.id?{event:'reaction',target:r.key.id,emoji:r.text||''}:null;
  if(present(m,'conversation'))return{kind:'text',text:m.conversation};
  const e=m.extendedTextMessage;
  // El color de fondo solo lo usan los estados de texto.
  if(e?.text)return{kind:'text',text:e.text,...(e.backgroundArgb?{bg:'#'+(num(e.backgroundArgb)>>>0&0xffffff).toString(16).padStart(6,'0')}:{})};
  for(const field in MEDIA){
    const x=m[field];
    if(!x)continue;
    const[k,label]=MEDIA[field];
    if(once||x.viewOnce)return{kind:'notice',text:`${label} de visualización única · ábrelo en el teléfono`};
    const md={k,label,p:x.directPath||'',key:b64(x.mediaKey),sha:b64(x.fileSha256),enc:b64(x.fileEncSha256),
      len:num(x.fileLength),mime:x.mimetype||'',name:x.fileName||x.title||'',w:num(x.width),h:num(x.height),secs:num(x.seconds)};
    if(x.ptt)md.ptt=true;
    // Las miniaturas son de pocos KB; una más grande no se guarda.
    if(x.jpegThumbnail?.length&&x.jpegThumbnail.length<40000)md.thumb=b64(x.jpegThumbnail);
    return{kind:'media',text:x.caption||'',md};
  }
  const loc=m.locationMessage||m.liveLocationMessage;
  if(loc)return{kind:'card',text:joined(m.liveLocationMessage?'📍 Ubicación en tiempo real':'📍 Ubicación',loc.name,loc.address,
    loc.degreesLatitude!=null&&`${(+loc.degreesLatitude).toFixed(5)}, ${(+loc.degreesLongitude).toFixed(5)}`)};
  if(m.contactMessage)return{kind:'card',text:joined('👤 Contacto',m.contactMessage.displayName)};
  if(m.contactsArrayMessage)return{kind:'card',text:joined('👥 Contactos',(m.contactsArrayMessage.contacts||[]).map(c=>c.displayName).join(', '))};
  const poll=Object.keys(m).find(k=>/^pollCreationMessage/.test(k)&&m[k]?.name!=null);
  if(poll)return{kind:'card',text:joined('📊 Encuesta: '+m[poll].name,...(m[poll].options||[]).map(o=>'○ '+o.optionName))};
  if(m.eventMessage)return{kind:'card',text:joined('📅 Evento',m.eventMessage.name)};
  if(m.groupInviteMessage)return{kind:'card',text:joined('Invitación a grupo',m.groupInviteMessage.groupName,m.groupInviteMessage.caption)};
  if(m.productMessage)return{kind:'card',text:joined('🛍 Producto',m.productMessage.product?.title)};
  if(m.orderMessage)return{kind:'card',text:joined('🧾 Pedido',m.orderMessage.orderTitle)};
  const reply=m.buttonsResponseMessage?.selectedDisplayText||m.listResponseMessage?.title||m.templateButtonReplyMessage?.selectedDisplayText||m.interactiveResponseMessage?.body?.text;
  if(reply)return{kind:'text',text:reply};
  const t=m.templateMessage?.hydratedTemplate||m.templateMessage?.hydratedFourRowTemplate;
  const business=t?joined(t.hydratedTitleText,t.hydratedContentText,t.hydratedFooterText)
    :joined(m.buttonsMessage?.contentText,m.listMessage?.title,m.listMessage?.description,m.interactiveMessage?.body?.text,
      m.highlyStructuredMessage?.hydratedHsm?.hydratedTemplate?.hydratedContentText);
  if(business)return{kind:'text',text:business};
  if(m.call||m.callLogMesssage)return{kind:'system',text:'📞 Llamada'};
  const unknown=Object.keys(m).some(k=>!SILENT.has(k)&&m[k]!=null&&typeof m[k]==='object');
  return unknown?{kind:'unsupported',text:'Contenido no compatible'}:null;
}

const STUB={1:['deleted','🚫 Mensaje eliminado'],2:['pending','🕓 Esperando el mensaje. Abre WhatsApp en tu teléfono.'],
  20:['system','Se creó el grupo'],21:['system','Cambió el nombre del grupo'],22:['system','Cambió la foto del grupo'],
  24:['system','Cambió la descripción del grupo'],27:['system','Se añadió a alguien al grupo'],28:['system','Se eliminó a alguien del grupo'],
  32:['system','Alguien salió del grupo'],40:['system','📞 Llamada perdida'],41:['system','📹 Videollamada perdida'],
  45:['system','📞 Llamada de grupo perdida'],46:['system','📹 Videollamada de grupo perdida']};
/** Entrada de historial (WebMessageInfo): contenido o aviso de sistema. */
export function classifyWeb(w){
  const c=classify(w?.message);
  if(c)return c;
  const s=STUB[num(w?.messageStubType)];
  return s?{kind:s[0],text:s[1]}:null;
}

export function preview(c){
  if(!c)return'';
  if(c.kind!=='media')return c.text.split('\n')[0];
  return`${ICON[c.md.k]} ${c.text||(c.md.k==='document'&&c.md.name)||(c.md.ptt?LABEL_PTT:c.md.label)}`;
}

export const fileSize=n=>!n?'':n<1024?n+' B':n<1048576?(n/1024).toFixed(0)+' KB':n<1073741824?(n/1048576).toFixed(1)+' MB':(n/1073741824).toFixed(2)+' GB';

/** Burbujas «Mensaje» guardadas por versiones anteriores: no se borran, solo se apartan. */
export const isLegacyGhost=m=>!m.md&&/^(?:[^:\n]{0,80}: )?Mensaje$/.test(m.text||'');

/** Caché LRU acotada por cantidad y bytes. Lo fijado (en pantalla o en el visor) no se libera. */
export class Lru{
  constructor(maxItems,maxBytes,free,pinned=()=>false){Object.assign(this,{maxItems,maxBytes,free,pinned,map:new Map(),bytes:0})}
  get(k){const e=this.map.get(k);if(!e)return;this.map.delete(k);this.map.set(k,e);return e.v}
  set(k,v,size=0){this.delete(k);this.map.set(k,{v,size});this.bytes+=size;this.trim(k)}
  delete(k){const e=this.map.get(k);if(!e)return;this.map.delete(k);this.bytes-=e.size;this.free(e.v,k)}
  trim(keep){for(const[k,e]of this.map){if(this.map.size<=this.maxItems&&this.bytes<=this.maxBytes)break;if(k!==keep&&!this.pinned(e.v,k))this.delete(k)}}
  clear(){for(const k of[...this.map.keys()])this.delete(k)}
}
