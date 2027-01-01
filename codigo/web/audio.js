// Notas de voz: WhatsApp exige Opus dentro de Ogg. WebView2 graba Opus dentro de WebM,
// así que se cambia el contenedor sin recodificar (no hay pérdida ni dependencias).

// Elementos EBML en los que se entra; los demás se leen o se saltan por tamaño.
const MASTER=new Set([0x18538067,0x1654AE6B,0xAE,0xE1,0x1F43B675,0xA0]);
function vint(b,at,keep){
  const first=b[at];if(!first)return null;
  let len=1,mask=0x80;while(!(first&mask)){mask>>=1;len++}
  if(at+len>b.length)return null;
  let value=keep?first:first&(mask-1),unknown=!keep&&(first&(mask-1))===mask-1;
  for(let i=1;i<len;i++){value=value*256+b[at+i];unknown&&=b[at+i]===255}
  return{value,len,unknown};
}
/** Paquetes Opus y cabecera de un WebM de MediaRecorder. */
export function parseWebm(b){
  const packets=[];let head=null,codec='',channels=1,track=0,current=0,at=0;
  while(at<b.length){
    const id=vint(b,at,true);if(!id)break;at+=id.len;
    const size=vint(b,at,false);if(!size)break;at+=size.len;
    if(MASTER.has(id.value))continue;
    if(size.unknown)break;
    const data=b.subarray(at,at+size.value),complete=at+size.value<=b.length;at+=size.value;
    if(!complete)break;
    if(id.value===0xD7)current=data.reduce((n,x)=>n*256+x,0);
    else if(id.value===0x86){codec=new TextDecoder().decode(data);if(codec.startsWith('A_OPUS'))track=current}
    else if(id.value===0x63A2&&data.length>=19)head=data;
    else if(id.value===0x9F)channels=data.at(-1);
    else if(id.value===0xA3||id.value===0xA1){
      const n=vint(data,0,false);
      if(!n||(track&&n.value!==track))continue;
      if(data[n.len+2]&6)throw new Error('audio con entrelazado no admitido');
      const packet=data.subarray(n.len+3);
      if(packet.length)packets.push(packet);
    }
  }
  if(!codec.startsWith('A_OPUS'))throw new Error('la grabación no es Opus');
  return{packets,head,channels};
}
/** Muestras (a 48 kHz) que contiene un paquete Opus, según su primer byte (RFC 6716). */
export function opusSamples(p){
  const config=p[0]>>3,code=p[0]&3;
  const ms=config<12?[10,20,40,60][config&3]:config<16?[10,20][config&1]:[2.5,5,10,20][config&3];
  return ms*48*(code===0?1:code===3?p[1]&63:2);
}
const CRC=Uint32Array.from({length:256},(_,i)=>{let r=i<<24;for(let k=0;k<8;k++)r=r&0x80000000?(r<<1)^0x04c11db7:r<<1;return r>>>0});
function page(packets,flags,granule,serial,seq){
  const lacing=[];
  for(const p of packets){let n=p.length;while(n>=255){lacing.push(255);n-=255}lacing.push(n)}
  const size=27+lacing.length+packets.reduce((n,p)=>n+p.length,0),out=new Uint8Array(size),v=new DataView(out.buffer);
  out.set([79,103,103,83,0,flags]);
  v.setBigUint64(6,BigInt(granule),true);v.setUint32(14,serial,true);v.setUint32(18,seq,true);
  out[26]=lacing.length;out.set(lacing,27);
  let at=27+lacing.length;for(const p of packets){out.set(p,at);at+=p.length}
  let crc=0;for(let i=0;i<size;i++)crc=((crc<<8)^CRC[((crc>>>24)^out[i])&255])>>>0;
  v.setUint32(22,crc,true);
  return out;
}
/** WebM/Opus → {ogg, seconds}. Lanza si no hay audio. */
export function webmToOgg(bytes,serial=(Math.random()*2**32)>>>0){
  const{packets,head,channels}=parseWebm(bytes);
  if(!packets.length)throw new Error('la grabación no contiene audio');
  const header=head||Uint8Array.from([79,112,117,115,72,101,97,100,1,channels,0x38,1,0x80,0xbb,0,0,0,0,0]);
  const preskip=header[10]|header[11]<<8;
  const vendor=new TextEncoder().encode('Fortune'),tags=new Uint8Array(16+vendor.length);
  tags.set(new TextEncoder().encode('OpusTags'));tags[8]=vendor.length;tags.set(vendor,12);
  const pages=[page([header],2,0,serial,0),page([tags],0,0,serial,1)];
  let group=[],segments=0,granule=0,seq=2;
  packets.forEach((p,i)=>{
    group.push(p);segments+=Math.floor(p.length/255)+1;granule+=opusSamples(p);
    const next=packets[i+1],last=!next;
    // Como mucho un segundo por página y 255 segmentos.
    if(last||group.length>=50||segments+Math.floor(next.length/255)+1>255){pages.push(page(group,last?4:0,granule,serial,seq++));group=[];segments=0}
  });
  const ogg=new Uint8Array(pages.reduce((n,p)=>n+p.length,0));
  let at=0;for(const p of pages){ogg.set(p,at);at+=p.length}
  return{ogg,seconds:Math.max(0,granule-preskip)/48000};
}
/** 64 barras de 0 a 100, como las que dibuja WhatsApp. */
export function waveform(samples,bars=64){
  const out=new Uint8Array(bars),step=samples.length/bars;
  if(!samples.length)return out;
  const sums=Array.from({length:bars},(_,i)=>{const a=Math.floor(i*step),z=Math.max(a+1,Math.floor((i+1)*step));let s=0;for(let k=a;k<z&&k<samples.length;k++)s+=Math.abs(samples[k]);return s/(z-a)});
  const max=Math.max(...sums);
  if(max>0)sums.forEach((s,i)=>out[i]=Math.round(100*s/max));
  return out;
}
export const clock=s=>{s=Math.max(0,Math.round(s||0));return`${Math.floor(s/60)}:${String(s%60).padStart(2,'0')}`};
