// Genera vectores de cifrado con el bridge oficial para verificar el descifrado en Rust.
import{readFileSync,writeFileSync,mkdirSync}from'node:fs';
import{createHash,randomBytes}from'node:crypto';
import{initWasmEngine,createWhatsAppClient}from'@oxidezap/whatsapp-rust-bridge';
initWasmEngine();
const kv=new Map(),key=(s,k)=>s+'\0'+k;
const store={get:async(s,k)=>kv.get(key(s,k))??null,set:async(s,k,v)=>{kv.set(key(s,k),v.slice())},delete:async(s,k)=>{kv.delete(key(s,k))},
  commitPatch:async()=>{},commitSnapshot:async()=>{},touchTcTokenSenderTimestamp:async()=>{},storeReceivedTcToken:async()=>{}};
const client=await createWhatsAppClient({connect(){},send(){},disconnect(){}},{execute:async()=>({statusCode:500,body:new Uint8Array()})},null,store);
const hex=b=>Buffer.from(b).toString('hex'),out=[];
for(const[type,size]of[['image',0],['image',1],['video',15],['audio',16],['document',17],['document',65535],['sticker',65536],['document',150001]]){
  const plain=randomBytes(size),chunks=[];
  const input=new ReadableStream({start(c){for(let i=0;i<size;i+=50000)c.enqueue(new Uint8Array(plain.subarray(i,i+50000)));c.close()}});
  const info=await client.encryptMediaStream(input,new WritableStream({write(c){chunks.push(Buffer.from(c))}}),type);
  const cipher=Buffer.concat(chunks);
  if(createHash('sha256').update(cipher).digest('hex')!==hex(info.fileEncSha256))throw new Error('huella inesperada');
  out.push({type,key:hex(info.mediaKey),enc:hex(info.fileEncSha256),sha:hex(info.fileSha256),plain:hex(plain),cipher:hex(cipher)});
}
mkdirSync(new URL('../../testdata/',import.meta.url),{recursive:true});
writeFileSync(new URL('../../testdata/media-vectors.json',import.meta.url),JSON.stringify(out));
console.log('vectores:',out.length);
process.exit(0);
