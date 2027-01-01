// Paletas de Fortune. Una sola fuente para la interfaz y la nueva pestaña.
(()=>{
const hex=c=>'#'+c.map(v=>Math.round(Math.max(0,Math.min(255,v))).toString(16).padStart(2,'0')).join('');
const rgb=h=>[1,3,5].map(i=>parseInt(h.slice(i,i+2),16));
const hsl=(h,s,l)=>{const a=s*Math.min(l,1-l),f=n=>{const k=(n+h/30)%12;return 255*(l-a*Math.max(-1,Math.min(k-3,9-k,1)))};return hex([f(0),f(8),f(4)])};
const toHsl=x=>{const[r,g,b]=rgb(x).map(v=>v/255),M=Math.max(r,g,b),m=Math.min(r,g,b),l=(M+m)/2,d=M-m;if(!d)return[0,0,l];
  const h=M===r?((g-b)/d+6)%6:M===g?(b-r)/d+2:(r-g)/d+4;return[h*60,d/(1-Math.abs(2*l-1)),l]};
const lum=h=>{const[r,g,b]=rgb(h).map(v=>{v/=255;return v<=.04045?v/12.92:((v+.055)/1.055)**2.4});return .2126*r+.7152*g+.0722*b};
const contrast=(a,b)=>{const[x,y]=[lum(a),lum(b)].sort((p,q)=>q-p);return(x+.05)/(y+.05)};
// Aclara u oscurece sin cambiar el tono hasta que se distinga del fondo.
const readable=(color,back,min)=>{let[h,s,l]=toHsl(color);const up=lum(back)<.3;let out=color;
  for(let i=0;i<50&&contrast(out,back)<min;i++){l=Math.max(0,Math.min(1,l+(up?.02:-.02)));out=hsl(h,s,l)}return out};
const on=c=>contrast(c,'#ffffff')>=contrast(c,'#101014')?'#ffffff':'#101014';
const P=(label,bg,surface,surface2,text,muted,line,accent,accent2,light)=>({label,bg,surface,surface2,text,muted,line,accent,accent2,light:!!light});
const themes={
 wine:P('Vino / Fortune','#1f1a24','#2b2432','#352c3d','#f2ecf4','#b4a8ba','#463a50','#a83250','#d4a65e'),
 midnight:P('Medianoche','#151922','#202735','#293345','#edf2f8','#aab7c8','#364355','#5878b8','#87b7df'),
 ocean:P('Océano','#14242a','#1d333b','#28434c','#eaf5f5','#a8c0c5','#34515b','#2f8790','#82c8bd'),
 light:P('Claro','#f2f3f6','#ffffff','#e8eaf0','#20232b','#545d6b','#d5d9e1','#8d3450','#8a632b',true),
 'midnight-wine':P('Midnight Wine','#17111c','#221927','#2d2033','#f3ecf2','#b9a7b9','#422f49','#8e2c56','#c99a6b'),
 obsidian:P('Obsidian','#0e0f11','#17191c','#212429','#eceef0','#a3a9b1','#31353c','#5f6b7c','#b9c2ce'),
 crimson:P('Crimson Night','#1a1013','#26171b','#321e23','#f6eced','#c0a7aa','#4a2d33','#b02a3b','#e0a07a'),
 gold:P('Royal Gold','#17140f','#221e16','#2d281d','#f5f0e4','#bcb196','#423a29','#a67c2e','#e3c277'),
 emerald:P('Emerald Shadow','#0f1915','#17251f','#1f3029','#ebf4ef','#a2bcb0','#2f473c','#23805c','#8fd0ae'),
 arctic:P('Arctic Blue','#eef3f8','#ffffff','#e2ebf4','#172330','#4d6073','#cbd8e6','#2b6ca8','#1f7a86',true),
 amethyst:P('Amethyst','#17131f','#221c2e','#2c243c','#f0ecf7','#b2a8c6','#40345a','#7a55b8','#c3a6ee'),
 graphite:P('Graphite','#1b1d1f','#25282b','#2f3337','#eef0f1','#aeb4b9','#41464b','#687680','#c4b59a'),
 rosewood:P('Rosewood','#1d1514','#2a1f1d','#362826','#f4edea','#bdaca6','#4b3936','#9c4a48','#d8a48f'),
 'deep-ocean':P('Deep Ocean','#0b1620','#11212f','#182d3f','#e8f1f7','#9cb4c7','#27435a','#1d6f9c','#6fc0c9'),
};
// De un solo color sale toda la paleta.
function palette(theme,accent){
  const base=themes[theme]||themes.wine,p={...base,light:base.light};
  if(/^#[0-9a-f]{6}$/i.test(accent||'')){
    const[h,s]=toHsl(accent),t=Math.min(s,.22),l=base.light;
    Object.assign(p,{bg:hsl(h,t,l?.955:.09),surface:hsl(h,t,l?1:.135),surface2:hsl(h,t,l?.92:.18),line:hsl(h,t,l?.84:.27),
      text:hsl(h,.15,l?.13:.94),muted:hsl(h,.1,l?.36:.7),accent,accent2:hsl((h+35)%360,Math.max(.25,Math.min(s,.65)),l?.34:.68)});
  }
  p.accent=readable(p.accent,p.surface,2.2);
  // El texto sobre el acento debe llegar a 4.5:1.
  for(let i=0;i<30&&contrast(p.accent,on(p.accent))<4.5;i++){const[h,s,l]=toHsl(p.accent);p.accent=hsl(h,s,l+(on(p.accent)==='#ffffff'?-.02:.02))}
  p.onAccent=on(p.accent);p.accent2=readable(p.accent2,p.surface,3);p.muted=readable(p.muted,p.surface2,4.5);
  p.good=p.light?'#1f7049':'#74c69d';p.danger=p.light?'#a63d3d':'#e08b8b';
  return p;
}
function apply(theme,accent,root=document.documentElement){
  const p=palette(theme,accent);
  for(const[k,v]of Object.entries({bg:p.bg,surface:p.surface,surface2:p.surface2,text:p.text,muted:p.muted,line:p.line,accent:p.accent,accent2:p.accent2,'on-accent':p.onAccent,good:p.good,danger:p.danger,'font-ui':'"Segoe UI",Arial,sans-serif','space-1':'4px','space-2':'8px','space-3':'12px','space-4':'16px','radius-sm':'7px','radius-md':'9px','radius-lg':'12px'}))root.style.setProperty('--'+k,v);
  root.style.colorScheme=p.light?'light':'dark';
  return p;
}
globalThis.FortuneTheme={themes,palette,apply,hsl,toHsl,contrast};
})();
