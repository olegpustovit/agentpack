// Squish Lab (artifact qae0eaegymz5) copied verbatim, colours aside: a seed draws the same shape here as there.
// squish.check.mjs proves it. Edit the lab, not this file.
const mul=a=>()=>{a|=0;a=a+0x6D2B79F5|0;let t=Math.imul(a^a>>>15,1|a);t=t+Math.imul(t^t>>>7,61|t)^t;return((t^t>>>14)>>>0)/4294967296};
const SCHEMA=[
['Body',[['hue','Hue','r',0,360,1],['size','Size','r',.75,1.12,.01],['squash','Squash','r',-.3,.35,.01],['lobes','Lobes','r',0,8,1],['lobeSize','Lobe size','r',.2,.6,.01],['lobeSpread','Lobe reach','r',.6,1.1,.01],['lumpy','Lumpy','r',0,1,.01],['peak','Peak','r',0,1,.01],['ears','Ears','o',['none','round','cat']],['arms','Arms','b'],['legs','Legs','b'],['antenna','Antenna','b']]],
['Satellites',[['sats','Count','r',0,4,1],['satMode','Mode','o',['orbit','drift','rise']],['accent','Accent','b']]],
['Motion',[['float','Float','r',0,1,.01],['speed','Speed','r',.3,2,.01],['chaos','Chaos','r',0,1,.01],['merge','Gooey','r',0,1,.01],['spin','Lobe spin','r',0,1,.01]]],
['Eyes',[['eyeSize','Size','r',.1,.22,.005],['eyeGap','Spacing','r',.3,.65,.01],['eyeY','Height','r',-.05,.35,.01],['lid','Sleepy lids','r',0,.6,.01],['gaze','Gaze chaos','r',0,1,.01],['blink','Blinks','r',0,1,.01]]],
['Mouth',[['mouth','Shape','o',['smile','cat','o','wavy','blep','smirk','none']],['mouthSize','Size','r',.6,1.4,.01]]],
['Wonk',[['tilt','Face tilt','r',-12,12,.5],['eyeTilt','Eye slope','r',-.12,.12,.005],['mouthShift','Mouth shift','r',-.35,.35,.01]]],
['Extras',[['blush','Blush','r',0,1,.01],['top','Top','o',['none','leaf','sprout','curl']],['muzzle','Muzzle','b'],['shade','Shading','r',0,1,.01]]]];
const KEYS=SCHEMA.flatMap(g=>g[1]);
const MOTION={Stable:{float:.15,speed:.7,chaos:.1,merge:.75},Floaty:{float:.85,speed:.5,chaos:.6,merge:.95},Jittery:{float:.35,speed:1.8,chaos:.9,merge:.5}};
const SYL=['bo','mi','pu','lu','ko','ni','pi','mo','zu','fu','ta','ri','ba','gu','wo','pe','chi','nu','po','ki'];
function nameGen(r){const a=SYL[r()*SYL.length|0],b=SYL[r()*SYL.length|0],n=r()<.3?a+a:r()<.8?a+b:a+b+'n';return n[0].toUpperCase()+n.slice(1)}
function generate(seed){const r=mul(seed),pick=a=>a[r()*a.length|0],rr=(a,b)=>+(a+(b-a)*r()).toFixed(3),ch=p=>r()<p;const lobes=ch(.4)?(r()*7|0)+2:0;
 return {seed,name:nameGen(r),hue:r()*360|0,size:rr(.85,1.05),squash:ch(.5)?rr(-.15,.3):0,lobes,lobeSize:rr(.28,.5),lobeSpread:rr(.7,.95),lumpy:rr(0,.7),peak:ch(.18)?rr(.4,1):0,
  ears:pick(['none','none','none','round','cat']),arms:ch(.25),legs:ch(.25),antenna:ch(.25),sats:ch(.3)?(r()*3|0)+1:0,satMode:pick(['orbit','drift','rise']),accent:ch(.4),
  float:rr(.1,.8),speed:rr(.6,1.4),chaos:rr(0,.7),merge:rr(.4,.95),spin:lobes&&ch(.4)?rr(.2,.8):0,
  eyeSize:rr(.13,.19),eyeGap:rr(.36,.56),eyeY:rr(.04,.26),lid:ch(.2)?rr(.25,.5):0,gaze:rr(0,.7),blink:rr(.3,.9),
  mouth:pick(['smile','smile','cat','cat','o','wavy','blep','smirk']),mouthSize:rr(.8,1.2),
  tilt:rr(-9,9),eyeTilt:rr(-.06,.06),mouthShift:rr(-.2,.2),blush:rr(.3,.8),top:pick(['none','none','leaf','sprout','curl']),muzzle:ch(.15),shade:rr(.4,.9)}}
// guardrails: clamp to schema, then the cuteness rules
function cute(p){for(const [k,,t,a,b] of KEYS){if(t==='r')p[k]=Math.min(b,Math.max(a,+p[k]||0));}
 SCHEMA.forEach(([,cs])=>cs.forEach(([k,,t,o])=>{if(t==='o'&&!o.includes(p[k]))p[k]=o[0];if(t==='b')p[k]=!!p[k]}));
 p.eyeGap=Math.max(p.eyeGap,p.eyeSize*1.7);if(p.peak>.3){p.antenna=false;if(p.top!=='none')p.top='none'}if(p.antenna&&p.top!=='none')p.top='none';if(p.muzzle){p.eyeY=Math.min(p.eyeY,.16);if(p.mouth==='none')p.mouth='smile'}
 p.name=String(p.name||'Blob').slice(0,18);return p}
// the crew from earlier versions: a seed plus the traits that make them who they are
const CREW=[
 [7,{name:'Pip',lid:0,merge:.35,hue:30,lobes:6,lobeSize:.46,lobeSpread:.9,lumpy:.15,spin:.35,top:'leaf',ears:'none',peak:0,arms:false,legs:false,antenna:false,sats:0,squash:0,mouth:'smile',muzzle:false,eyeY:.1,tilt:-5,eyeTilt:-.03}],
 [12,{name:'Honey',lid:0,hue:72,lobes:0,ears:'round',muzzle:true,squash:.15,lumpy:.35,peak:0,arms:false,legs:false,antenna:false,sats:0,top:'none',mouth:'smile',eyeGap:.48,tilt:4}],
 [21,{name:'Gloop',lid:0,hue:162,lobes:0,arms:true,antenna:true,legs:false,ears:'none',peak:0,sats:0,mouth:'wavy',eyeGap:.36,eyeSize:.19,tilt:8,float:.6,top:'none',muzzle:false,squash:.05}],
 [33,{name:'Drip',hue:268,lobes:0,peak:1,lid:.45,mouth:'smirk',tilt:-4,lumpy:.1,ears:'none',arms:false,legs:false,antenna:false,sats:0,squash:-.1,muzzle:false,top:'none',mouthShift:.12}],
 [42,{name:'Fizz',lid:0,hue:112,lobes:0,sats:4,satMode:'rise',accent:false,mouth:'blep',eyeSize:.17,tilt:6,chaos:.6,ears:'none',peak:0,arms:false,legs:false,antenna:false,squash:.12,top:'none',muzzle:false,lid:0}],
 [56,{name:'Waddle',lid:0,hue:300,lobes:0,legs:true,squash:.25,mouth:'o',eyeGap:.58,eyeSize:.13,top:'sprout',ears:'none',peak:0,arms:false,antenna:false,sats:0,muzzle:false,lid:0}],
 [64,{name:'Orbie',hue:232,lobes:0,sats:1,satMode:'orbit',accent:true,lid:.4,mouth:'smile',tilt:10,lumpy:0,ears:'none',peak:0,arms:false,legs:false,antenna:false,squash:0,top:'none',muzzle:false}]
].map(([seed,t])=>cute({...generate(seed),...t,seed}));
// The only change from the lab: saturated colours instead of pastels. Yellows stay light or they turn olive.
const vivid=(h,d)=>'oklch('+(.66+.19*Math.max(0,Math.cos((h-95)*Math.PI/180))+d).toFixed(3)+' .24 '+h+')';
const tones=(p,id)=>id?['var(--id-'+id+')','color-mix(in oklab,var(--id-'+id+') 72%,#000)','color-mix(in oklab,var(--id-'+id+') 25%,#fff)']
 :[vivid(p.hue,0),vivid(p.hue,-.14),'oklch(.96 .04 '+p.hue+')'];
let uid=0;
function build(p,s,o={}){const r=mul(p.seed*7919+13),R=24*p.size,B=[],[base,shade,light]=tones(p,o.color),acc=vivid((p.hue+180)%360,0);
 const amp=k=>p.float*R*.1*k*(1+p.chaos*r());
 const ball=(x,y,rad,k=1,dirx,diry)=>{const a=(dirx===undefined?Math.atan2(y,x):Math.atan2(diry,dirx))+(r()-.5)*Math.PI*2*p.chaos,A=amp(k),d=(1.8+r()*1.6*p.chaos)/p.speed;
  return {x,y,r:rad,dx:A*Math.cos(a),dy:A*Math.sin(a),d,dl:-r()*d}};
 const sq=p.squash;
 B.push(ball(0,0,R*(1-Math.abs(sq)*.4),.4));
 if(sq>.04){B.push(ball(-R*sq*1.1,R*sq*.3,R*(1-sq*.5),.6),ball(R*sq*1.1,R*sq*.3,R*(1-sq*.5),.6))}
 if(sq<-.04){B.push(ball(0,-R*-sq*1.2,R*(1+sq*.6),.6))}
 const lob=[],a0=r()*Math.PI*2;
 for(let i=0;i<p.lobes;i++){const a=a0+i*Math.PI*2/p.lobes+(r()-.5)*p.lumpy*.5,dist=R*p.lobeSpread,rad=R*p.lobeSize*(1+(r()-.5)*p.lumpy*.5);lob.push(ball(Math.cos(a)*dist,Math.sin(a)*dist,rad,1))}
 for(let i=0;i<Math.round(p.lumpy*4);i++){const a=r()*Math.PI*2,dist=R*(.62+r()*.22);B.push(ball(Math.cos(a)*dist,Math.sin(a)*dist,R*(.24+r()*.16),.8))}
 [[.55,.75],[.36,1.13],[.2,1.5]].forEach(([rr,yy],i)=>{if(p.peak>i*.33+.01)B.push(ball(R*.1*i*p.peak,-R*yy,R*rr,1+i*.6,0,-1))});
 if(p.ears==='round')B.push(ball(-R*.72,-R*.75,R*.33,.3),ball(R*.72,-R*.75,R*.33,.3));
 if(p.ears==='cat')B.push(ball(-R*.6,-R*.8,R*.25,.3),ball(R*.6,-R*.8,R*.25,.3),ball(-R*.7,-R*1.03,R*.14,.5),ball(R*.7,-R*1.03,R*.14,.5));
 if(p.arms)B.push(ball(-R*1.12,R*.12,R*.3,2.2,-1,0),ball(R*1.12,R*.12,R*.3,2.2,1,0));
 if(p.legs){const L1=ball(-R*.45,R*1.18,R*.28,1.2,0,1),L2=ball(R*.45,R*1.18,R*.28,1.2,0,1);L2.dl=L1.dl-L1.d;L2.d=L1.d;B.push(L1,L2)}
 if(p.antenna)B.push(ball(0,-R*1.32,R*.25,2,0,-1));
 const sats=[];for(let i=0;i<p.sats;i++){const rad=R*(.18+r()*.1),d=(3+r()*2.5)/p.speed;
  if(p.satMode==='orbit')sats.push({k:'o',r:rad,ax:R*(1.3+r()*.35),ay:R*(.22+r()*.2),d,dl:-r()*d,y:(r()-.5)*R*.3});
  else if(p.satMode==='rise')sats.push({k:'r',x:(r()-.5)*R*.6,y:-R*.45,r:rad,rh:-R*(1.6+r()*.5),dx:(r()-.5)*R*.6,d:d*.7,dl:-r()*d*.7});
  else{const a=-Math.PI/2+(r()-.5)*Math.PI*1.4;sats.push({...ball(Math.cos(a)*R*1.15,Math.sin(a)*R*1.15,rad,0),k:'d',dx:Math.cos(a)*R*.45,dy:Math.sin(a)*R*.45,d:d,dl:-r()*d})}}
 // fit: scale/translate so the body sits on the ground inside the frame
 const all=B.concat(lob);let x0=1e9,x1=-1e9,y0=1e9,y1=-1e9;all.forEach(b=>{x0=Math.min(x0,b.x-b.r);x1=Math.max(x1,b.x+b.r);y0=Math.min(y0,b.y-b.r);y1=Math.max(y1,b.y+b.r)});
 sats.forEach(t=>{if(t.k==='o'){x0=Math.min(x0,-t.ax-t.r);x1=Math.max(x1,t.ax+t.r)}});
 if(p.top!=='none')y0-=R*.45;
 const sc=Math.min(1.15,70/(y1-y0),80/(x1-x0)),tx=50-(x0+x1)/2*sc,ty=88-y1*sc;
 const C=(b,f)=>'<circle'+(b.d?' class="b" style="--dx:'+b.dx.toFixed(2)+'px;--dy:'+b.dy.toFixed(2)+'px;--d:'+b.d.toFixed(2)+'s;--dl:'+b.dl.toFixed(2)+'s"':'')+' cx="'+b.x.toFixed(2)+'" cy="'+b.y.toFixed(2)+'" r="'+b.r.toFixed(2)+'" fill="'+f+'"/>';
 const S=(t,f)=>t.k==='o'?'<g class="ox" style="--ax:'+t.ax.toFixed(1)+'px;--ay:'+t.ay.toFixed(1)+'px;--d:'+t.d.toFixed(2)+'s;--dl:'+t.dl.toFixed(2)+'s;--dl2:'+(t.dl-t.d/2).toFixed(2)+'s"><g class="oy"><circle cy="'+t.y.toFixed(1)+'" r="'+t.r.toFixed(2)+'" fill="'+f+'"/></g></g>'
  :t.k==='r'?'<circle class="rise" style="--rh:'+t.rh.toFixed(1)+'px;--dx:'+t.dx.toFixed(1)+'px;--d:'+t.d.toFixed(2)+'s;--dl:'+t.dl.toFixed(2)+'s" cx="'+t.x.toFixed(1)+'" cy="'+t.y.toFixed(1)+'" r="'+t.r.toFixed(2)+'" fill="'+f+'"/>':C(t,f);
 const layer=(f,fa)=>B.map(b=>C(b,f)).join('')+(lob.length?'<g'+(p.spin>.01?' class="rot" style="--d:'+(16/(p.spin*2+.2)/p.speed).toFixed(2)+'s"':'')+'>'+lob.map(b=>C(b,f)).join('')+'</g>':'')+sats.map(t=>S(t,p.accent?fa:f)).join('');
 const id='sq'+(++uid),blur=(2+p.merge*2.6).toFixed(2);
 const topY=y0+(p.top!=='none'?R*.45:0)+2.5;
 const top={leaf:'<path d="M0 '+topY+' q-1 -5 2 -8" fill="none" stroke="#7a5a3a" stroke-width="1.6" stroke-linecap="round"/><path d="M2 '+(topY-6)+' q8 -7 14 -2 q-7 7 -14 2z" fill="#7fd08a"/>',
  sprout:'<path d="M0 '+topY+' q0 -4 1 -6" fill="none" stroke="#6f9a4a" stroke-width="1.6" stroke-linecap="round"/><path d="M1 '+(topY-6)+' q-9 -6 -12 1 q7 3 12 -1z" fill="#8cc96a"/><path d="M1 '+(topY-6)+' q7 -8 12 -2 q-6 5 -12 2z" fill="#a6d982"/>',
  curl:'<path d="M-1 '+(topY+1)+' c-3 -7 5 -11 8 -5" fill="none" stroke="'+shade+'" stroke-width="2.4" stroke-linecap="round"/>',none:''}[p.top];
 const sh=o.lite||o.tiny||p.shade<.03?0:p.shade*2.6;
 return '<svg viewBox="7 11 86 86" class="'+(o.tiny?'tiny':'')+'" aria-hidden="true"><defs><filter id="'+id+'" x="-60%" y="-60%" width="220%" height="220%" color-interpolation-filters="sRGB"><feGaussianBlur stdDeviation="'+blur+'"/><feColorMatrix values="1 0 0 0 0  0 1 0 0 0  0 0 1 0 0  0 0 0 24 -10"/></filter></defs>'+
  '<ellipse class="shadow" cx="50" cy="92" rx="'+Math.min(30,(x1-x0)*sc*.38).toFixed(1)+'" ry="3.2"/><g class="turn"><g class="body"><g transform="translate('+tx.toFixed(2)+' '+ty.toFixed(2)+') scale('+sc.toFixed(3)+')">'+
  (sh?'<g filter="url(#'+id+')">'+layer(shade,vivid((p.hue+180)%360,-.14))+'</g>':'')+'<g class="lit" style="--sh:'+sh.toFixed(2)+'" filter="url(#'+id+')">'+layer(base,acc)+'</g>'+
  '<g class="detail">'+top+'</g><g class="fp"><g class="face">'+face(p,s,R,base,light)+'</g></g></g><g class="fx">'+fx(s)+'</g></g></g></svg>'}
function face(p,s,R,base,light){const r=mul(p.seed+99),e0=p.eyeSize*R,z=s==='needs'?1.22:s==='working'?.9:1,er=e0*z,gap=Math.max(p.eyeGap*R,e0*1.7),ey=p.eyeY*R,sl=p.eyeTilt*R,L=-gap,Rr=gap,yl=ey-sl,yr=ey+sl;
 const lid=p.lid>.02&&(s==='idle'||s==='working');
 const one=(cx,cy,i)=>'<g class="eye'+(s==='idle'&&p.blink>.02?' blink':'')+'" style="--bd:'+(2.4+(1-p.blink)*7).toFixed(1)+'s;animation-delay:'+(i*.07)+'s"><circle class="e" cx="'+cx.toFixed(2)+'" cy="'+cy.toFixed(2)+'" r="'+er.toFixed(2)+'"/>'+(lid?'<rect x="'+(cx-er-1).toFixed(2)+'" y="'+(cy-er-1.2).toFixed(2)+'" width="'+(2*er+2).toFixed(2)+'" height="'+(2*er*p.lid+1.2).toFixed(2)+'" fill="'+base+'"/><path class="ln" d="M'+(cx-er-.3).toFixed(2)+' '+(cy-er+2*er*p.lid).toFixed(2)+' H'+(cx+er+.3).toFixed(2)+'"/>':'')+'</g>';
 const gz=(inner,k)=>{if(s!=='idle'||p.gaze<.03)return inner;const d=(3+r()*4)*(1.3-p.gaze*.6);return '<g class="gz" style="--gx:'+(p.gaze*er*.5).toFixed(2)+'px;--gy:'+(p.gaze*er*.32).toFixed(2)+'px;--gd:'+d.toFixed(2)+'s;--gl:'+(-r()*d).toFixed(2)+'s">'+inner+'</g>'};
 const arc=(cx,cy,up)=>{const w=er*.95;return '<path class="ln b" d="M'+(cx-w).toFixed(2)+' '+(cy+(up?.8:0)).toFixed(2)+' Q'+cx.toFixed(2)+' '+(cy+(up?-w*.75:w*.65)).toFixed(2)+' '+(cx+w).toFixed(2)+' '+(cy+(up?.8:0)).toFixed(2)+'"/>'};
 let o='';const mx=p.mouthShift*R*.4,my=ey+e0*1.25+1.2,k=p.mouthSize;
 if(p.muzzle)o+='<ellipse class="detail" cx="'+mx.toFixed(2)+'" cy="'+(my-.6).toFixed(2)+'" rx="'+(gap*.6).toFixed(2)+'" ry="'+(gap*.42).toFixed(2)+'" fill="'+light+'"/><ellipse class="e detail" cx="'+mx.toFixed(2)+'" cy="'+(my-2.4).toFixed(2)+'" rx="1.6" ry="1.1"/>';
 if(s==='done')o+='<g class="eye">'+arc(L,yl,1)+arc(Rr,yr,1)+'</g>';else if(s==='asleep')o+='<g class="eye">'+arc(L,yl,0)+arc(Rr,yr,0)+'</g>';
 else o+=p.gaze>.55?gz(one(L,yl,0))+gz(one(Rr,yr,1)):gz(one(L,yl,0)+one(Rr,yr,1));
 const bo=p.blush*({idle:1,working:.6,needs:.8,done:1.1,asleep:.7}[s]);
 if(bo>.02)o+='<g class="detail"><ellipse class="bl" cx="'+(L-er*.7).toFixed(2)+'" cy="'+(yl+er+2.6).toFixed(2)+'" rx="'+(e0*1.05).toFixed(2)+'" ry="'+(e0*.6).toFixed(2)+'" opacity="'+Math.min(1,bo).toFixed(2)+'"/><ellipse class="bl" cx="'+(Rr+er*.7).toFixed(2)+'" cy="'+(yr+er+2.6).toFixed(2)+'" rx="'+(e0*1.05).toFixed(2)+'" ry="'+(e0*.6).toFixed(2)+'" opacity="'+Math.min(1,bo).toFixed(2)+'"/></g>';
 let m;const sm='<path class="ln" d="M-2.8 0 Q0 3 2.8 0"/>';
 if(s==='needs')m='<ellipse class="mo" cx="0" cy="1.6" rx="1.7" ry="2.1"/>';
 else if(s==='working')m='<ellipse class="mo chew" cx="0" cy=".8" rx="1.4" ry="1.4"/>';
 else if(s==='done')m='<path class="mo" d="M-3.2 0 Q0 6 3.2 0Z"/><path class="tg" d="M-1.6 3.4 Q0 1.6 1.6 3.4 Q0 4.6 -1.6 3.4Z"/>';
 else if(s==='asleep')m='<ellipse class="mo" cx="0" cy=".8" rx="1.2" ry=".9"/>';
 else m={smile:sm,cat:'<path class="ln" d="M-3.2 0 q1.6 2.2 3.2 0 q1.6 2.2 3.2 0"/>',o:'<ellipse class="mo" cx="0" cy="1" rx="1.4" ry="1.8"/>',wavy:'<path class="ln" d="M-3.5 1 q1.2 -1.6 2.35 0 q1.2 1.6 2.35 0 q1.2 -1.6 2.35 0"/>',
  blep:sm+'<path class="tg" d="M.3 1.2 q1.5 3.8 3 0Z"/>',smirk:'<path class="ln" d="M-2.6 .8 Q.5 2.8 3.2 -1.3"/>',none:''}[p.mouth];
 o+='<g class="detail" transform="translate('+mx.toFixed(2)+' '+my.toFixed(2)+') scale('+k+')">'+m+'</g>';
 if(s==='needs')o+='<path class="sweat detail" fill="#a8dcff" d="M'+(Rr+er+3).toFixed(2)+' '+(ey-er*2.2).toFixed(2)+' q2.4 3.6 0 5 q-2.4 -1.4 0 -5z"/>';
 return '<g transform="rotate('+p.tilt+')">'+o+'</g>'}
const star=(x,y,s,f)=>'<path class="star" style="animation-delay:'+(x%7)/10+'s" fill="'+f+'" transform="translate('+x+' '+y+') scale('+s+')" d="M0 -4 Q.6 -.6 4 0 Q.6 .6 0 4 Q-.6 .6 -4 0 Q-.6 -.6 0 -4Z"/>';
function fx(s){if(s==='asleep')return '<text class="z" x="74" y="22">z</text><text class="z z2" x="84" y="13">z</text>';if(s==='done')return star(16,30,1,'#ffc94d')+star(86,24,.8,'#ff8fa3')+star(82,74,.7,'#ffc94d')+star(20,72,.6,'#8fd3ff');return ''}
export { generate, cute, build, CREW, MOTION, mul }
