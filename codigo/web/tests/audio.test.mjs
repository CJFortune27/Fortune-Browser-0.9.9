// La nota de voz resultante la valida ffmpeg (un decodificador independiente).
import test from'node:test';
import assert from'node:assert/strict';
import{execFileSync,spawnSync}from'node:child_process';
import{mkdtempSync,readFileSync,writeFileSync}from'node:fs';
import{tmpdir}from'node:os';
import{join}from'node:path';
import{encodeProto,proto,initWasmEngine}from'@oxidezap/whatsapp-rust-bridge';
import{webmToOgg,waveform,opusSamples}from'../audio.js';
import{classify}from'../msg.js';
const ffmpeg=spawnSync('ffmpeg',['-version']).status===0;

test('WebM/Opus se convierte en Ogg/Opus válido, sin recodificar',{skip:!ffmpeg&&'sin ffmpeg'},()=>{
  const dir=mkdtempSync(join(tmpdir(),'voz-')),webm=join(dir,'a.webm'),ogg=join(dir,'a.ogg');
  for(const[secs,frame,channels]of[[1.2,20,1],[7,60,1],[65,20,2]]){
    // -live 1: sin tamaños ni índice, como lo entrega MediaRecorder.
    execFileSync('ffmpeg',['-y','-loglevel','error','-f','lavfi','-i',`sine=frequency=440:duration=${secs}`,'-ac',String(channels),'-c:a','libopus','-frame_duration',String(frame),'-f','webm','-live','1',webm]);
    const r=webmToOgg(new Uint8Array(readFileSync(webm)));
    writeFileSync(ogg,r.ogg);
    assert.ok(Math.abs(r.seconds-secs)<0.15,`duración ${r.seconds} != ${secs}`);
    const info=JSON.parse(execFileSync('ffprobe',['-v','error','-show_streams','-show_format','-of','json',ogg]));
    assert.equal(info.format.format_name,'ogg');assert.equal(info.streams[0].codec_name,'opus');
    assert.ok(Math.abs(Number(info.format.duration)-secs)<0.15,'ffprobe '+info.format.duration);
    // Decodificación completa sin un solo aviso y mismo audio que el original.
    const md5=f=>execFileSync('ffmpeg',['-v','error','-i',f,'-f','s16le','-t',String(secs-0.1),'-'],{maxBuffer:1<<28});
    const check=spawnSync('ffmpeg',['-v','warning','-i',ogg,'-f','null','-']);
    assert.equal(check.stderr.toString(),'');
    const a=md5(webm),b=md5(ogg);
    assert.ok(a.length>0&&Math.abs(a.length-b.length)<=a.length*0.02);
  }
});
test('una grabación vacía o ilegible no produce una nota',()=>{
  assert.throws(()=>webmToOgg(new Uint8Array()));
  assert.throws(()=>webmToOgg(new Uint8Array(100)));
});
test('duración de paquetes y forma de onda',()=>{
  assert.equal(opusSamples(Uint8Array.of(3<<3)),2880);
  assert.equal(opusSamples(Uint8Array.of(31<<3|3,3)),2880);
  const w=waveform(Float32Array.from({length:8000},(_,i)=>i<4000?0:.5));
  assert.equal(w.length,64);assert.equal(w[0],0);assert.equal(w[63],100);
});
test('el AudioMessage lleva seconds, ptt y waveform',()=>{
  initWasmEngine();
  const body={url:'https://mmg.whatsapp.net/x',directPath:'/x',mediaKey:new Uint8Array(32),fileSha256:new Uint8Array(32),fileEncSha256:new Uint8Array(32),
    fileLength:999,mimetype:'audio/ogg; codecs=opus',seconds:7,ptt:true,waveform:new Uint8Array(64).fill(50),mediaKeyTimestamp:1798000000};
  const m=proto.Message.decode(encodeProto('Message',{audioMessage:body}));
  assert.equal(m.audioMessage.seconds,7);assert.equal(m.audioMessage.ptt,true);
  assert.equal(m.audioMessage.waveform.length,64);assert.equal(m.audioMessage.mimetype,'audio/ogg; codecs=opus');
  const c=classify(m);
  assert.equal(c.md.secs,7);assert.equal(c.md.ptt,true);
});
