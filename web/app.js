import {solve} from './motion.js';
import {duration,sections,sample,trace} from './path.js';
import {drawPlan} from './fallback.js';

const $ = id => document.getElementById(id);
const all = selector => Array.from(document.querySelectorAll(selector));
const clamp = (x, max) => Math.max(0, Math.min(max, x));
const degrees = n => (n*180/Math.PI).toFixed(1)+'°';
const pad = $('ink'), paper = pad.getContext('2d');
const chart = $('plot').getContext('2d');
const ink = document.createElement('canvas');
ink.width=1188; ink.height=840;
const pen=ink.getContext('2d');
pen.scale(4,4);
pen.lineJoin=pen.lineCap='round';
pen.lineWidth=.99;
pen.strokeStyle='#173c43';
paper.scale(3,3);
const guide=document.createElement('canvas');
guide.width=pad.width;guide.height=pad.height;
const outline=guide.getContext('2d');
outline.scale(3,3);
outline.strokeStyle='#a9bbb6';outline.lineWidth=1;
trace(outline, duration);

const reduced=matchMedia('(prefers-reduced-motion: reduce)').matches;
let playing=!reduced, manual=false, resume=false, resumeAfterFork=false, view='iso', scene;
let t=sections[2].start-3.4, lastTime, dirty=true, inkDirty=true;
let pose=solve(), drawing, prevPoint;
const history=[];
const invalidate=()=>{dirty=true;};
const refresh=()=>{dirty=true;inkDirty=true;};
const text=(id,value)=>{if($(id).textContent!==value) $(id).textContent=value;};
$('time').max=duration;

function playback(on) {
  playing=on;
  $('playIcon').setAttribute('d',on?'M6 4h4v16H6zM14 4h4v16h-4z':'M6 4 20 12 6 20Z');
  $('play').setAttribute('aria-label',on?'暂停':'播放');
  lastTime=undefined;
  invalidate();
}
function seek(value) {
  t=clamp(value,duration);
  if (t>=duration) playback(false);
  refresh();
}
function showControls() {
  const fork=view==='fork';
  $('readouts').hidden=fork;
  $('forkInfo').hidden=!fork;
  $('transport').hidden=fork||manual;
  $('dragControls').hidden=fork||!manual;
  $('split').hidden=!fork;
  $('extra').hidden=!['head','rope','elbow'].includes(view);
  for (const button of all('[data-view]')) button.setAttribute('aria-pressed',button.dataset.view===view);
}
function turn(id) {
  if (view==='fork' && id!=='fork') playback(resumeAfterFork && !manual);
  if (id==='fork' && view!=='fork') { resumeAfterFork=playing; playback(false); }
  view=id;
  scene?.view(id);
  text('extra',id==='elbow'?'查看左肘':id==='rope'?'显示前夹板':'隐藏前夹板');
  showControls();
  invalidate();
}
function changeMode(enable) {
  if (manual===enable) return;
  manual=enable;
  history.length=0;
  if (manual) {
    resume=playing;
    playback(false);
    $('lift').value=0;
    pen.clearRect(0,0,297,210);
    pose=solve(pose.paperX,pose.paperY,+$('lift').value);
  } else playback(resume);
  text('manual',manual?'返回回放':'自由拖笔 ↗');
  $('compare').disabled=manual;
  showControls();
  refresh();
}
function renderPaper() {
  const x=pose.paperX,y=pose.paperY;
  paper.clearRect(0,0,297,210);
  paper.fillStyle='#cfdad7';
  for(let i=8.5;i<297;i+=10) for(let j=5;j<210;j+=10) paper.fillRect(i,j,.75,.75);
  if (!manual && $('compare').checked) paper.drawImage(guide,0,0,297,210);
  paper.drawImage(ink,0,0,297,210);
  paper.beginPath();
  paper.arc(x,y,6.8,0,Math.PI*2);
  paper.fillStyle='#e15c2526';paper.fill();
  paper.strokeStyle='#d9501e';paper.lineWidth=.9;paper.stroke();
  paper.beginPath();paper.arc(x,y,2.8,0,Math.PI*2);
  paper.fillStyle=pose.lift>.01?'#fff':'#d9501e';paper.fill();paper.stroke();
}
function plot() {
  const w=720,h=162;
  chart.clearRect(0,0,w,h);
  chart.strokeStyle='#dce5e2';chart.lineWidth=2;
  for (const y of [18,81,144]) {chart.beginPath();chart.moveTo(0,y);chart.lineTo(w,y);chart.stroke();}
  const samples=140, span=6;
  const lifts=Array.from({length:samples+1},(_,i)=>{
    const secs=t+span*(i/samples-.78);
    return manual?(history[history.length-1-samples+i]??0):sample(clamp(secs,duration)).coords[2];
  });
  for (let k=0;k<2;k++) {
    chart.strokeStyle=k?'#d26033':'#137563';chart.lineWidth=4;chart.lineJoin='round';
    chart.beginPath();
    lifts.forEach((v,i)=>{
      const speed=i?(v-lifts[i-1])*samples/span:0;
      const y=k?81-Math.max(-61,Math.min(61,speed*2.15)):144-v*21;
      chart.lineTo(i*w/samples,y);
    });
    chart.stroke();
  }
  if(!manual){chart.fillStyle='#253d3a66';chart.fillRect(.78*w,8,2,h-16);}
}
function update() {
  if (!manual) {
    const {coords,section}=sample(t);
    pose=solve(...coords);
    if(inkDirty){pen.clearRect(0,0,297,210);trace(pen,t);}
    text('task',sections[section].name);
    $('time').value=t;
    text('clock',t.toFixed(2)+' / '+duration.toFixed(1)+' s');
    for(const btn of all('[data-part]')) btn.setAttribute('aria-pressed',+btn.dataset.part===section);
  } else {
    text('task','自由拖笔');
    text('height',pose.lift.toFixed(1)+' mm');
    text('pen',pose.lift>.01?'落笔':'抬笔');
  }
  const up=pose.lift>.01, fork=view==='fork';
  text('phase',fork?'拆分':up?'抬笔':'落笔');
  if(fork) text('task','双定滑轮');
  $('phase').classList.toggle('up',up&&!fork);
  text('x',pose.paperX.toFixed(1));text('y',pose.paperY.toFixed(1));text('z',pose.lift.toFixed(2));
  text('drum',(pose.drumAngle*180/Math.PI).toFixed(1));
  text('angles',degrees(pose.left.delta)+' / '+degrees(pose.right.delta));
  text('wheels',degrees(pose.pulleyAngle)+' / '+degrees(pose.pulleyAngle));
  text('length',pose.lift.toFixed(2)+' mm');
  if(!fork) {renderPaper();plot();}
  if(scene) scene.draw(pose,inkDirty);
  else drawPlan($('world'),pose,ink);
  inkDirty=false;
}
function animate(now) {
  if(playing && lastTime!==undefined){
    t=(t+Math.min((now-lastTime)/1000,.25)*+$('rate').value)%duration;
    refresh();
  }
  if(manual && view!=='fork' && (!history.length || now-lastSample>42)) {
    lastSample=now;
    if (history.length>140) history.shift();
    history.push(pose.lift);
    plot();
  }
  lastTime=now;
  if(dirty){dirty=false;update();}
  requestAnimationFrame(animate);
}
let lastSample=0;
function pointer(e) {
  const rect=pad.getBoundingClientRect();
  const x=clamp((e.clientX-rect.left)*297/rect.width,297), y=clamp((e.clientY-rect.top)*210/rect.height,210);
  pose=solve(x,y,+$('lift').value);
  if(pose.lift===0) {
    pen.beginPath();pen.moveTo(...(prevPoint||[x,y]));pen.lineTo(x,y);pen.stroke();
  }
  prevPoint=[x,y]; refresh();
}
pad.onpointerdown=e=>{
  if(drawing!=null || e.button!==0) return;
  changeMode(true);drawing=e.pointerId;prevPoint=null;
  pad.setPointerCapture(drawing);pointer(e);
};
pad.onpointermove=e=>{if(e.pointerId===drawing)pointer(e);};
pad.onlostpointercapture=()=>{drawing=null;prevPoint=null;};
$('lift').oninput=()=>{pose=solve(pose.paperX,pose.paperY,+$('lift').value);prevPoint=null;invalidate();};
$('pen').onclick=()=>{$('lift').value=pose.lift>.01?0:4;$('lift').oninput();};
$('clear').onclick=()=>{pen.clearRect(0,0,297,210);refresh();};
$('back').onclick=()=>changeMode(false);
$('manual').onclick=()=>changeMode(!manual);
$('compare').onchange=invalidate;
$('time').oninput=e=>{playback(false);seek(+e.target.value);};
$('reset').onclick=()=>{playback(false);seek(0);};
$('play').onclick=()=>{if(t>=duration)seek(0);playback(!playing);};
$('slow').onclick=()=>{
  if(scene) turn('rope');
  $('rate').value=.25;seek(sections[2].start-.12);playback(true);
};
$('gap').oninput=e=>{text('pct',e.target.value+'%');scene?.gap(+e.target.value/100);};
$('join').onclick=()=>{$('gap').value=0;$('gap').dispatchEvent(new Event('input'));};
$('open').onclick=()=>{$('gap').value=100;$('gap').dispatchEvent(new Event('input'));};
$('return').onclick=()=>{turn('iso');if(manual)changeMode(false);};
$('assembled').onclick=()=>turn('rope');
$('extra').onclick=()=>text('extra',scene.extra());
$('home').onclick=()=>scene?.home();
$('plus').onclick=()=>scene?.zoom(1.25);
$('minus').onclick=()=>scene?.zoom(.8);
for(const b of all('[data-view]')) b.onclick=()=>turn(b.dataset.view);
for(const b of all('[data-part]')) b.onclick=()=>{seek(sections[+b.dataset.part].start);playback(true);};
$('help').onclick=()=>{const was=playing;playback(false);$('notes').onclose=()=>playback(was);$('notes').showModal();};
addEventListener('keydown',e=>{
  if($('notes').open || e.target.matches('input,select') || manual || view==='fork')return;
  if(e.code==='Space' && (!e.target.matches('button') || e.target.matches('[data-view],[data-part]'))){e.preventDefault();$('play').click();}
  if(e.key==='ArrowLeft'||e.key==='ArrowRight'){e.preventDefault();playback(false);seek(t+(e.key==='ArrowLeft'?-.05:.05));}
});
document.addEventListener('visibilitychange',()=>{lastTime=undefined;});
new ResizeObserver(invalidate).observe($('stage'));
async function start() {
  if(matchMedia('(pointer: coarse)').matches) text('hint','单指旋转　·　双指缩放');
  try {
    const {viewer}=await import('./viewer.js');
    scene=await viewer($('world'),ink,invalidate);
    scene.view(view);
    scene.gap(+$('gap').value/100);
  } catch(error) {
    console.warn('使用平面预览',error);
    $('world').replaceWith($('world').cloneNode());
    view='top';
    document.querySelector('nav').hidden=$('tools').hidden=true;
    text('hint','3D 未能加载 · 当前为二维俯视图');
  }
  $('loading').hidden=true;
  showControls();playback(playing);
  requestAnimationFrame(animate);
}
start();
