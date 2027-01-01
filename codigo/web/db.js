// IndexedDB: mismo almacén 'kv' de versiones anteriores (sin subir versión de la base).
import{isLegacyGhost,preview}from'./msg.js';
const enc=new TextEncoder(),dec=new TextDecoder(),SEP='\u0001';
export const pack=v=>enc.encode(JSON.stringify(v)),unpack=b=>b==null?null:JSON.parse(dec.decode(b));
export const msgKey=(jid,m)=>jid+SEP+String(Math.floor((m.t||0)*1000)).padStart(15,'0')+SEP+m.id;

export async function openDb(){
  const db=await new Promise((ok,no)=>{const r=indexedDB.open('fortune-wa',1);r.onupgradeneeded=()=>r.result.createObjectStore('kv');r.onsuccess=()=>ok(r.result);r.onerror=()=>no(r.error)});
  const tx=(mode,fn)=>new Promise((ok,no)=>{const t=db.transaction('kv',mode),q=fn(t.objectStore('kv'));t.oncomplete=()=>ok(q?.result);t.onerror=t.onabort=()=>no(t.error)});
  const K=(s,k)=>[s,k],range=(s,p='')=>IDBKeyRange.bound([s,p],[s,p+'\uffff']);
  const commit=(name,state,removed,added,wipe)=>tx('readwrite',o=>{if(wipe)o.delete(range('mutation_mac',name+':'));for(const k of removed)o.delete(K('mutation_mac',k));for(const[k,v]of added)o.put(v,K('mutation_mac',k));o.put(state,K('sync_version',name))});
  // Contrato de almacenamiento que exige el bridge.
  const store={
    get:async(s,k)=>(await tx('readonly',o=>o.get(K(s,k))))??null,
    set:async(s,k,v)=>{await tx('readwrite',o=>{o.put(v.slice(),K(s,k))})},
    delete:async(s,k)=>{await tx('readwrite',o=>{o.delete(K(s,k))})},
    listKeys:async(s,p)=>(await tx('readonly',o=>o.getAllKeys(range(s,p)))).map(k=>k[1]),
    commitPatch:(n,st,rm,add)=>commit(n,st,rm,add,false),
    commitSnapshot:(n,st,e)=>commit(n,st,[],e,true),
    touchTcTokenSenderTimestamp:async()=>{},storeReceivedTcToken:async()=>{},
    capabilities:{enumerate:true}};

  // Lee y escribe un mensaje dentro de la misma transacción. change(anterior) => nuevo | null.
  function upsert(o,jid,id,change){
    const mid=K('ui_mid',jid+SEP+id),q=o.get(mid);
    q.onsuccess=()=>{
      const oldKey=q.result&&dec.decode(q.result);
      const write=old=>{const next=change(old);if(!next)return;const key=msgKey(jid,next);
        if(oldKey&&oldKey!==key)o.delete(K('ui_msg',oldKey));o.put(pack(next),K('ui_msg',key));o.put(enc.encode(key),mid)};
      if(!oldKey)return write(null);
      const g=o.get(K('ui_msg',oldKey));g.onsuccess=()=>write(unpack(g.result));
    };
  }
  // Un reenvío o el historial no pisan lo que ya se sabe; el contenido real sustituye a «esperando».
  const merge=(old,m)=>{
    if(!old)return m;
    if(old.kind==='deleted')return null;
    const better=['pending','unsupported','error','legacy'].includes(old.kind)&&m.kind!=='pending';
    const next={...(better?m:old),st:Math.max(old.st||1,m.st||1)};
    if(m.kind==='deleted')Object.assign(next,{kind:'deleted',text:m.text,md:undefined});
    return next;
  };
  return{
    store,tx,range,K,
    /** Guarda en una sola transacción y devuelve los mensajes que no existían. */
    async put(jid,list){
      const added=[];
      if(list.length)await tx('readwrite',o=>{for(const m of list)upsert(o,jid,m.id,old=>{if(!old)added.push(m);return merge(old,m)})});
      return added;
    },
    async update(jid,id,fn){let out=null;await tx('readwrite',o=>upsert(o,jid,id,old=>old&&(out=fn(old))));return out},
    /** Página ordenada de antigua a reciente; before/after son claves de msgKey. */
    page(jid,{before,after,limit=50}={}){
      const low=jid+SEP,high=jid+SEP+'\uffff';
      const r=IDBKeyRange.bound(['ui_msg',after||low],['ui_msg',before||high],!!after,!!before),out=[];
      return tx('readonly',o=>{const c=o.openCursor(r,after?'next':'prev');c.onsuccess=()=>{const x=c.result;if(x&&out.length<limit){out.push(unpack(x.value));x.continue()}}})
        .then(()=>after?out:out.reverse());
    },
    async move(from,to){
      for(;;){const some=await this.page(from,{limit:200});if(!some.length)return;
        await this.put(to,some);
        await tx('readwrite',o=>{for(const m of some){o.delete(K('ui_msg',msgKey(from,m)));o.delete(K('ui_mid',from+SEP+m.id))}})}
    },
    /** Pasa los mensajes que iban dentro de cada chat (0.9.2) al almacén paginado. No borra nada. */
    async migrate(jid,chat){
      const old=chat.msgs;
      if(!old?.length)return false;
      const list=old.filter(m=>m?.id).map(m=>{
        if(isLegacyGhost(m))return{...m,kind:'legacy'};
        if(!m.md)return{...m,kind:'text'};
        const text=(m.text||'').replace(/(📷 (Foto$)?|🎥 Video$|🎤 Audio$|📄 .*$|Sticker$)/u,'').trim();
        const label={image:'Foto',video:'Video',audio:'Audio',document:'Documento',sticker:'Sticker'}[m.md.k];
        return{...m,kind:'media',text,md:{...m.md,label}};
      });
      await this.put(jid,list);
      const last=[...list].reverse().find(m=>m.kind!=='legacy');
      chat.preview=last?preview(last):'';
      chat.msgs=[];
      return true;
    },
  };
}
