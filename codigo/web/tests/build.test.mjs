// Coherencia entre fuente, bundle, bridge y WASM.
import test from'node:test';
import assert from'node:assert/strict';
import{readFileSync,existsSync}from'node:fs';
import{createHash}from'node:crypto';
import{build}from'esbuild';
import{fileURLToPath}from'node:url';
const at=p=>fileURLToPath(new URL(p,import.meta.url));
const read=p=>readFileSync(at(p),'utf8');
const pkg=JSON.parse(read('../package.json'));

test('wa/wa.js es exactamente lo que genera la fuente',async()=>{
  const out=await build({absWorkingDir:at('..'),entryPoints:['wa.js'],bundle:true,platform:'browser',format:'esm',target:'es2022',minify:true,
    legalComments:'none',alias:{'node:fs':'./fs.js'},write:false,logLevel:'error'});
  assert.equal(out.outputFiles[0].text,read('../../../wa/wa.js'),'el bundle no coincide: ejecuta `npm run build`');
});
test('wa.wasm es el del bridge declarado',()=>{
  const sha=p=>createHash('sha256').update(readFileSync(at(p))).digest('hex');
  assert.equal(pkg.dependencies['@oxidezap/whatsapp-rust-bridge'],'0.28.3');
  assert.equal(JSON.parse(read('../node_modules/@oxidezap/whatsapp-rust-bridge/package.json')).version,'0.28.3');
  assert.equal(sha('../../../wa/wa.wasm'),sha('../node_modules/@oxidezap/whatsapp-rust-bridge/dist/whatsapp_rust_bridge_bg.wasm'));
});
test('cada id que usa wa.js existe en ui.html',()=>{
  const ui=read('../../src/ui.html');
  for(const[,id]of read('../wa.js').matchAll(/\$\('(\w+)'\)/g))assert.ok(ui.includes(`id="${id}"`),'falta #'+id);
});
test('los scripts de ui.html y theme.js tienen sintaxis válida',()=>{
  for(const[,code]of read('../../src/ui.html').matchAll(/<script>([\s\S]*?)<\/script>/g))new Function(code);
  new Function(read('../../src/theme.js'));
});
test('los temas de Rust y JavaScript coinciden',async()=>{
  await import('../../src/theme.js').catch(()=>new Function(read('../../src/theme.js'))());
  const rust=JSON.parse(read('../../src/profiles.rs').match(/(?:pub\(super\) )?const THEMES: \[&str; \d+\] = (\[.*?\]);/)[1]);
  assert.deepEqual(rust.sort(),Object.keys(globalThis.FortuneTheme.themes).sort());
});
test('cualquier color elegido conserva el contraste',async()=>{
  if(!globalThis.FortuneTheme)new Function(read('../../src/theme.js'))();
  const{palette,contrast,hsl,themes}=globalThis.FortuneTheme;
  const colors=['#000000','#ffffff','#ffff00','#777777'];
  for(let h=0;h<360;h+=30)for(const l of[.1,.5,.9])colors.push(hsl(h,.9,l));
  for(const theme of Object.keys(themes))for(const accent of['',...colors]){
    const p=palette(theme,accent),where=theme+' '+accent;
    assert.ok(contrast(p.text,p.surface)>=7,'texto '+where);
    assert.ok(contrast(p.text,p.surface2)>=4.5,'texto2 '+where);
    assert.ok(contrast(p.muted,p.surface2)>=4.4,'secundario '+where);
    assert.ok(contrast(p.onAccent,p.accent)>=4.4,'botón '+where);
    assert.ok(contrast(p.accent,p.surface)>=1.6,'acento '+where);
    assert.ok(contrast(p.accent2,p.surface)>=3,'acento2 '+where);
  }
});
