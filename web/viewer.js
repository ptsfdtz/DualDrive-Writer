import * as T from 'three';
import { OrbitControls } from './vendor/OrbitControls.js';
import { loadGeometry } from './geometry.js';
import { solve, springPath, cordPath } from './motion.js';

const zAxis = new T.Vector3(0, 0, 1);
const centre = solve();
const vector = (x,y,z) => new T.Vector3(x,y,z);
const toolPoint = (pose, x, y, z) => vector(x,y,z).applyAxisAngle(zAxis, pose.toolAngle)
  .add(vector(pose.pen[0], pose.pen[1], 0));

export async function viewer(canvas, ink, invalidate) {
  const parts = await loadGeometry();
  const renderer = new T.WebGLRenderer({ canvas, antialias: true, alpha: true });
  renderer.setPixelRatio(Math.min(devicePixelRatio, 1.75));
  renderer.shadowMap.enabled = true;
  renderer.shadowMap.type = T.PCFShadowMap;
  const scene = new T.Scene();
  const camera = new T.OrthographicCamera(-300,300,300,-300,.1,3500);
  camera.up.copy(zAxis);
  const controls = new OrbitControls(camera, canvas);
  controls.minZoom = .35;
  controls.maxZoom = 18;
  controls.zoomSpeed = 1.25;
  controls.addEventListener('change', invalidate);
  scene.add(new T.HemisphereLight(0xfffefa, 0xd9e5ed, 1.78));
  const key = new T.DirectionalLight(0xfff7eb, 2.05);
  key.position.set(-120,-120,920);
  key.target.position.set(260,235,34);
  key.castShadow = true;
  Object.assign(key.shadow.camera, { left:-365,right:365,top:365,bottom:-365,near:25,far:1800 });
  key.shadow.mapSize.set(1536,1536);
  key.shadow.normalBias = .19;
  key.shadow.bias = -.00009;
  key.shadow.radius = 4;
  key.shadow.intensity = .78;
  const rim = new T.DirectionalLight(0xd3e3ee, 1.05);
  rim.position.set(250,410,260);
  scene.add(key, key.target, rim);
  const ground = new T.Mesh(new T.PlaneGeometry(2400,2400),
    new T.ShadowMaterial({ opacity: .10 }));
  ground.position.set(260,235,-20.15);
  ground.receiveShadow = true;
  scene.add(ground);

  const meshes = [];
  function attach(name, group, geometry, material, slide) {
    const mesh = new T.Mesh(geometry, material);
    mesh.matrixAutoUpdate = false;
    mesh.castShadow = name !== 'A4';
    mesh.receiveShadow = true;
    scene.add(mesh);
    meshes.push({ name, group, mesh, slide });
    return mesh;
  }
  for (const {name, group, rgb, positions, indices, slide} of parts) {
    const geo = new T.BufferGeometry();
    geo.setAttribute('position',new T.BufferAttribute(positions,3));
    geo.setIndex(new T.BufferAttribute(indices,1));
    geo.computeVertexNormals();
    const metal = /Screw|Bolt|Bearing|Axle|Socket|Shaft|BodyMark|Flange|Wrist$|Carrier/.test(name);
    const color = new T.Color().setRGB(...rgb, T.SRGBColorSpace);
    if (name === 'Board') color.set(0xc6bcab);
    if (name === 'Mat') color.set(0x3c5351);
    if (name === 'A4') color.set(0xfffefa);
    if (/^Drum$|DrumBack|GuidePulley|IdlerBack/.test(name)) color.set(0xe76731);
    const mat = new T.MeshStandardMaterial({ color, metalness: metal ? .42 : .04, roughness: metal ? .39 : .68 });
    attach(name, group, geo, mat, slide);
  }
  const paperMap = new T.CanvasTexture(ink);
  paperMap.colorSpace = T.SRGBColorSpace;
  paperMap.anisotropy = Math.min(4,renderer.capabilities.getMaxAnisotropy());
  const drawn = new T.Mesh(new T.PlaneGeometry(297,210),
    new T.MeshBasicMaterial({ map:paperMap, transparent:true, depthWrite:false }));
  drawn.position.set(260,145,1.724);
  scene.add(drawn);

  // White radial ticks make the identical rotations of the sheaves visible.
  for (const [x, id] of [[6,'A'],[25,'B']]) {
    const tick = new T.BoxGeometry(.75,.17,2.5);
    tick.rotateZ(centre.toolAngle);
    tick.translate(...toolPoint(centre,x,-3.06,158.9).toArray());
    attach('Tick'+id, 'pulley'+id, tick, new T.MeshBasicMaterial({color:0xfffbeb}));
  }
  const cord = attach('Cord','tool',new T.BufferGeometry(),new T.MeshStandardMaterial({color:0xe03f12}));
  const spring = attach('Spring','tool',new T.BufferGeometry(),new T.MeshStandardMaterial({color:0x89949d,metalness:.38}));
  function tube(mesh, line, radius) {
    const curve = new T.CatmullRomCurve3(line.map(p=>vector(...p)));
    mesh.geometry.dispose();
    mesh.geometry = new T.TubeGeometry(curve, line.length, radius, 8, false);
  }

  let view = 'iso', left = false, hidePlate = false, amount = .68, lastLift;
  let pose = centre, focus, lastHeading, width=0, height=0, span;
  function frame() {
    const {pen,toolAngle} = pose;
    switch (view) {
      case 'top': return [vector(260,235,45),vector(0,-.0001,1),560,535];
      case 'elbow': return [vector(...(left?pose.left:pose.right).elbow).setZ(left?67:72),vector(left?-.82:.82,-1,.66),155,132];
      case 'head': return [toolPoint(pose,23,0,86),vector(.55,-1,.36),195,204,toolAngle];
      case 'rope': return [toolPoint(pose,27,0,133),vector(.23,-1,.22),117,92,toolAngle];
      case 'tip': return [vector(pen[0],pen[1],26),vector(-.72,-1,.29),90,72];
      case 'fork': return [toolPoint(pose,16,0,121),vector(1,-1.3,.59),152,146,toolAngle];
      default: return [vector(260,225,29),vector(.4,-1,1.24),620,506];
    }
  }
  function resize() {
    width = canvas.clientWidth; height = canvas.clientHeight;
    if (width < 1 || height < 1) return;
    renderer.setSize(width,height,false);
    const ratio = width / height;
    const h = Math.max(span[0] / ratio,span[1]) / 2;
    Object.assign(camera,{left:-h*ratio,right:h*ratio,top:h,bottom:-h});
    camera.updateProjectionMatrix();
  }
  function home() {
    const [pos,dir,w,h,angle=0] = frame();
    focus = pos; lastHeading=angle; span = [w,h];
    controls.target.copy(focus);
    camera.position.copy(focus).add(dir.normalize().applyAxisAngle(zAxis,angle).multiplyScalar(1120));
    camera.zoom = 1;
    resize();
    controls.update();
    invalidate();
  }
  function draw(next, changed) {
    pose=next;
    if (width !== canvas.clientWidth || height !== canvas.clientHeight) resize();
    if (changed) paperMap.needsUpdate = true;
    if (lastLift !== pose.lift) {
      tube(cord,cordPath(pose,true),.55);
      tube(spring,springPath(pose,true),.34);
      lastLift=pose.lift;
    }
    const split=view==='fork';
    drawn.visible=ground.visible=!split;
    for (const {mesh,group,name,slide} of meshes) {
      mesh.visible = split ? !!slide : !(hidePlate && name==='BridgeFront');
      if (!mesh.visible) continue;
      mesh.matrix.fromArray(pose.transforms[group]);
      if (split) {
        const offset=vector(...slide).multiplyScalar(amount).applyAxisAngle(zAxis,pose.toolAngle);
        mesh.matrix.elements[12]+=offset.x;
        mesh.matrix.elements[13]+=offset.y;
        mesh.matrix.elements[14]+=offset.z;
      }
      mesh.matrixWorldNeedsUpdate=true;
    }
    // Follow a moving detail without discarding the user's orbit and pan.
    const [target,,,,heading=0]=frame();
    for (const v of [camera.position,controls.target]) {
      v.sub(focus).applyAxisAngle(zAxis,heading-lastHeading).add(target);
    }
    focus=target;lastHeading=heading;
    controls.update();
    renderer.render(scene,camera);
  }
  home();
  return {
    draw, home,
    view(id){ view=id; left=false; hidePlate=id==='rope'; home(); },
    extra(){ if(view==='elbow') { left=!left; home(); return left?'查看右肘':'查看左肘'; }
      hidePlate=!hidePlate; invalidate(); return hidePlate?'显示前夹板':'隐藏前夹板'; },
    gap(f){ amount=f; invalidate(); },
    zoom(f){ camera.zoom=T.MathUtils.clamp(camera.zoom*f, controls.minZoom, controls.maxZoom); camera.updateProjectionMatrix(); invalidate(); }
  };
}
