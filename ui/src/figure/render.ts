// The live figure drawn as line art (mockup v8): flat fills, then a full-screen pass that draws
// outlines from a depth jump and folds from a normal change, in the `--figure` colour.
//
// The person is the Quaternius mannequin (CC0). Its seated pose gives the arm rig (shoulder,
// bone lengths, head, ears, eyes, pocket) and the body capsules, so the IK of arm.ts and the
// collisions of capsules.ts work on the drawn body itself. The body plays its clips; the right
// arm and hand are ours while a hand is on the phone, blended per joint with the clip's own
// (`FrameState.arm.weight`). The phone keeps the sensor's orientation as-is; the arm follows.

import * as THREE from "three";
import { GLTFLoader } from "three/addons/loaders/GLTFLoader.js";
import {
  armFromAngles,
  type ArmPose,
  type ArmRig,
  type Goal,
  pocketPose,
  type ReachPlan,
  rigForHeight,
  settledPlan,
  planCurl,
} from "./arm";
import { type BoneSample, type BoneTransform, type Capsule, fitCapsules, type Push, phonePoints, pushOut, updateCapsules } from "./capsules";
import type { Attach, FrameState, View } from "./director";
import { blendCurl, type FingerCurl, FINGERS, type GripId, handPoints } from "./grip";
import { type Quat, type Vec3, yawOf } from "./orient";
import type { PhoneBox } from "./phone";
import {
  blendAngles,
  gripsFor,
  LiveReach,
  keyPath,
  type KeyPose,
  pathDuration,
  samplePath,
  type Scene,
  sceneGoal,
} from "./reach";
import type { Palette } from "./palette";
import { buildRoom, riseCamera, type Room } from "./scenes";
import { springStep } from "./spring";
import { add, conj, fromTo, mul, nearAngle, normalize, rotate, slerp, sub, unit } from "./vec";

/** The phone's camera island and its (dark) screen: the accent, darker. */
const PHONE_ISLAND_SHADE = 0.9;
const PHONE_SCREEN_SHADE = 0.5;

/** Bone names as three.js keeps them (dots removed from the glTF names). */
const bone = (name: string) => THREE.PropertyBinding.sanitizeNodeName(name);
const B = {
  hips: bone("DEF-hips"),
  head: bone("DEF-head"),
  neck: bone("DEF-neck"),
  upperR: bone("DEF-upper_arm.R"),
  upperL: bone("DEF-upper_arm.L"),
  foreR: bone("DEF-forearm.R"),
  handR: bone("DEF-hand.R"),
  thighR: bone("DEF-thigh.R"),
};
const FINGER_BONES: Record<(typeof FINGERS)[number] | "thumb", string[]> = {
  index: ["DEF-f_index.01.R", "DEF-f_index.02.R", "DEF-f_index.03.R"].map(bone),
  middle: ["DEF-f_middle.01.R", "DEF-f_middle.02.R", "DEF-f_middle.03.R"].map(bone),
  ring: ["DEF-f_ring.01.R", "DEF-f_ring.02.R", "DEF-f_ring.03.R"].map(bone),
  pinky: ["DEF-f_pinky.01.R", "DEF-f_pinky.02.R", "DEF-f_pinky.03.R"].map(bone),
  thumb: ["DEF-thumb.01.R", "DEF-thumb.02.R", "DEF-thumb.03.R"].map(bone),
};
/** The mannequin's capsules that stand for the rig's torso and thighs. */
const RIG_CAPSULES: Record<string, string> = {
  [bone("DEF-hips")]: "pelvis",
  [bone("DEF-spine.001")]: "belly",
  [bone("DEF-spine.002")]: "chest",
  [bone("DEF-spine.003")]: "chest",
  [bone("DEF-neck")]: "neck",
  [bone("DEF-head")]: "head",
  [bone("DEF-thigh.R")]: "thigh_r",
  [bone("DEF-thigh.L")]: "thigh_l",
};
/** How far the person steps back from the desk when standing (m). */
const STEP_BACK = 0.3;
/** The share of the pocketed phone's length out of the trousers: its top edge. */
const POCKET_SHOWN = 0.28;
/** The glow of the pocketed phone, against the one in the hand (the mockup's). */
const POCKET_GLOW = 0.25;
const UP_V = new THREE.Vector3(0, 1, 0);
/**
 * In the pocket the phone is depth-tested as if this much nearer the camera: the trousers it
 * pokes through around the lip never cover it, a hand or forearm in front of it still does.
 */
const POCKET_PULL_M = 0.025;
/** How far the chair rolls back, and how far the standing person turns to the right. */
const CHAIR_BACK = 0.55;
const STAND_TURN = (-35 * Math.PI) / 180;
/** The holding arm and hand never push the phone (it is in that hand). */
const HOLDING = /(upper_arm|forearm|hand|f_|thumb)[^L]*R$/;

/** The clips the person plays (the GLB holds only these). */
export const CLIPS = [
  "Idle_Loop",
  "Sitting_Idle_Loop",
  "Sitting_Talking_Loop",
  "Sitting_Enter",
  "Sitting_Exit",
] as const;

// ---- small conversions (the figure maths uses [w, x, y, z] and [x, y, z] arrays) --------

const tq = (q: Quat, out: THREE.Quaternion) => out.set(q[1], q[2], q[3], q[0]);
const fq = (q: THREE.Quaternion): Quat => [q.w, q.x, q.y, q.z];
const tv = (v: Vec3, out: THREE.Vector3) => out.set(v[0], v[1], v[2]);
const fv = (v: THREE.Vector3): Vec3 => [v.x, v.y, v.z];

/** A pose in a frame: `p` then `q`. */
interface Pose {
  p: Vec3;
  q: Quat;
}
const compose = (a: Pose, b: Pose): Pose => ({ p: add(a.p, rotate(a.q, b.p)), q: normalize(mul(a.q, b.q)) });
const relative = (a: Pose, b: Pose): Pose => ({ p: rotate(conj(a.q), sub(b.p, a.p)), q: normalize(mul(conj(a.q), b.q)) });
const mixPose = (a: Pose, b: Pose, t: number): Pose => ({
  p: [a.p[0] + (b.p[0] - a.p[0]) * t, a.p[1] + (b.p[1] - a.p[1]) * t, a.p[2] + (b.p[2] - a.p[2]) * t],
  q: slerp(a.q, b.q, t),
});
const smooth = (x: number) => {
  const t = Math.min(1, Math.max(0, x));
  return t * t * (3 - 2 * t);
};

// ---- the line-art pass ------------------------------------------------------------------

const EDGE_VERT = `varying vec2 vUv;void main(){vUv=uv;gl_Position=vec4(position.xy,0.,1.);}`;
// Outlines where depth jumps (8 taps), folds where the normal turns, folds at 0.55 alpha.
const EDGE_FRAG = `uniform sampler2D tN,tD;uniform vec2 res;uniform float near,far,px;uniform vec3 col;varying vec2 vUv;
float ld(vec2 uv){float z=texture2D(tD,uv).x*2.-1.;return 2.*near*far/(far+near-z*(far-near));}
void main(){vec2 s=px/res;float d=ld(vUv);vec3 n=texture2D(tN,vUv).xyz;float sil=0.,fold=0.;
 for(int i=0;i<8;i++){float a=float(i)*.785398;vec2 o=vec2(cos(a),sin(a))*s;
  float d1=ld(vUv+o);sil=max(sil,smoothstep(.035,.07,abs(d1-d)/min(d,d1)));
  vec3 n1=texture2D(tN,vUv+o*.6).xyz;fold=max(fold,smoothstep(.32,.5,length(n1-n)));}
 float a=max(sil,fold*.55);gl_FragColor=vec4(col,a);}`;

/** Everything about the person that depends on the height and the phone. */
interface Body {
  heightCm: number;
  box: PhoneBox;
  rig: ArmRig;
  /** Head-bone-local eye and ear, and the head capsule centre (to follow the clip's head). */
  eyeLocal: THREE.Vector3;
  earLocal: THREE.Vector3;
  headLocal: THREE.Vector3;
  /** The pocket in the right thigh bone's frame: the phone moves with the thigh. */
  pocketLocal: Pose;
  /** Fixed rotations from the rig's arm frames to the mannequin's bones. */
  upperOff: THREE.Quaternion;
  foreOff: THREE.Quaternion;
  handOff: THREE.Quaternion;
  capsules: Capsule[];
  points: Vec3[];
  room: Room;
  chairZ: number;
  openCurl: FingerCurl;
}

/** The live arm: the reach plan followed, and when it last needed to be chosen again. */
interface Live {
  scene: Scene;
  reach: LiveReach;
  push: Push | undefined;
  shown: Vec3;
  shownVel: Vec3;
}

/** What the current key-pose path needs, computed when it starts. */
interface PathCache {
  key: string;
  keys: KeyPose[];
  seconds: number;
  /** The phone in the hand at the start (null: picked up later, on attach) and its curl. */
  relA: Pose | null;
  curlA: FingerCurl;
  curlB: FingerCurl;
  gripB: GripId | null;
}

export interface RenderInfo {
  /** CPU time of the last frame (ms): update plus draw calls. */
  frameMs: number;
}

export class FigureRenderer {
  readonly canvas: HTMLCanvasElement;
  private readonly gl: THREE.WebGLRenderer;
  private readonly scene = new THREE.Scene();
  private readonly camera = new THREE.PerspectiveCamera(30, 1, 0.05, 40);
  private readonly normalTarget: THREE.WebGLRenderTarget;
  private readonly normalMat = new THREE.MeshNormalMaterial();
  private readonly edgeMat: THREE.ShaderMaterial;
  private readonly edgeScene = new THREE.Scene();
  private readonly edgeCam = new THREE.OrthographicCamera(-1, 1, 1, -1, 0, 1);

  private readonly model: THREE.Object3D;
  private readonly skins: THREE.SkinnedMesh[] = [];
  private readonly personMat: THREE.MeshBasicMaterial;
  private readonly mixer: THREE.AnimationMixer;
  private readonly actions = new Map<string, THREE.AnimationAction>();
  private readonly clipSeconds = new Map<string, number>();
  private current: { name: string; action: THREE.AnimationAction } | null = null;
  private readonly bones = new Map<string, THREE.Bone>();
  private readonly fingerBones: Record<string, THREE.Bone[]> = {};
  /** The arm and hand bones we drive, in parent-first order. */
  private readonly driven: THREE.Bone[] = [];
  private readonly clipLocal: THREE.Quaternion[] = [];

  private readonly phone = new THREE.Group();
  private readonly phoneBody: THREE.Mesh;
  private readonly phoneIsland: THREE.Mesh;
  private readonly phoneScreen: THREE.Mesh;
  private readonly glow: THREE.Sprite;
  /**
   * In the pocket the phone is drawn over the person, cut at the pocket's lip (`lip`): one
   * clean shape with its own outline and the lip's line across it, not the bits of it that
   * poke through the trousers.
   */
  private readonly lip = new THREE.Plane();
  private readonly phoneLines: THREE.LineSegments;
  private readonly lipLine: THREE.LineSegments;
  private pocketDrawn = false;
  /** How far the phone is drawn nearer the camera than it is (m): see `POCKET_PULL_M`. */
  private readonly pocketPull = { value: 0 };

  private body: Body | null = null;
  private seatedZ = 0;
  private holdGap = 0;
  /** The last frame drawn, to draw again when the person changes. */
  private lastShown: { state: FrameState; glow: number } | null = null;
  /** Share of the pocketed phone's length inside the leg (smoke page, report). */
  pocketHidden = 0;
  private facing = 0;
  private live: Live | null = null;
  private path: PathCache | null = null;
  private lastAttach: Attach | null = null;
  /** The phone's pose drawn last frame (scene). */
  private phonePose: Pose = { p: [0, 0, 0], q: [1, 0, 0, 0] };
  private nowMs = 0;
  info: RenderInfo = { frameMs: 0 };

  // Scratch objects reused every frame.
  private readonly v1 = new THREE.Vector3();
  private readonly v2 = new THREE.Vector3();
  private readonly q1 = new THREE.Quaternion();
  private readonly q2 = new THREE.Quaternion();
  private readonly camP = new THREE.Vector3();
  private readonly camT = new THREE.Vector3();
  private readonly boneWorld = new Map<string, BoneTransform>();
  private readonly hiddenForEdges: THREE.Object3D[] = [];

  private readonly palette: Palette;

  private constructor(gltf: { scene: THREE.Object3D; animations: THREE.AnimationClip[] }, palette: Palette) {
    this.palette = palette;
    const lineColour = palette.line;
    const accent = new THREE.Color(palette.accent);
    this.gl = new THREE.WebGLRenderer({ antialias: true, alpha: true, powerPreference: "high-performance" });
    this.gl.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
    this.gl.setClearColor(0x000000, 0);
    this.canvas = this.gl.domElement;
    this.canvas.style.display = "block";
    this.canvas.style.width = "100%";
    this.canvas.style.height = "100%";

    this.normalTarget = new THREE.WebGLRenderTarget(4, 4, { depthTexture: new THREE.DepthTexture(4, 4) });
    this.edgeMat = new THREE.ShaderMaterial({
      transparent: true,
      depthTest: false,
      depthWrite: false,
      uniforms: {
        tN: { value: this.normalTarget.texture },
        tD: { value: this.normalTarget.depthTexture },
        res: { value: new THREE.Vector2(4, 4) },
        near: { value: this.camera.near },
        far: { value: this.camera.far },
        col: { value: new THREE.Color(lineColour) },
        px: { value: 1 },
      },
      vertexShader: EDGE_VERT,
      fragmentShader: EDGE_FRAG,
    });
    this.edgeScene.add(new THREE.Mesh(new THREE.PlaneGeometry(2, 2), this.edgeMat));

    // The person.
    this.model = gltf.scene;
    this.personMat = new THREE.MeshBasicMaterial({ color: new THREE.Color(palette.skin), transparent: true, opacity: 1 });
    this.model.traverse((o) => {
      const sk = o as THREE.SkinnedMesh;
      if (sk.isSkinnedMesh) {
        sk.material = this.personMat;
        sk.frustumCulled = false;
        this.skins.push(sk);
      }
      const b = o as THREE.Bone;
      if (b.isBone) this.bones.set(b.name, b);
    });
    this.scene.add(this.model);
    this.mixer = new THREE.AnimationMixer(this.model);
    for (const clip of gltf.animations) {
      this.actions.set(clip.name, this.mixer.clipAction(clip));
      this.clipSeconds.set(clip.name, clip.duration);
    }
    for (const name of [B.upperR, B.foreR, B.handR]) this.driven.push(this.need(name));
    for (const [f, names] of Object.entries(FINGER_BONES)) {
      this.fingerBones[f] = names.map((n) => this.need(n));
      this.driven.push(...this.fingerBones[f]);
    }
    for (let i = 0; i < this.driven.length; i++) this.clipLocal.push(new THREE.Quaternion());

    // The phone: orange body, darker camera island on the back, the screen, a soft glow.
    this.phoneBody = new THREE.Mesh(new THREE.BoxGeometry(1, 1, 1), new THREE.MeshBasicMaterial({ color: accent }));
    this.phoneIsland = new THREE.Mesh(new THREE.BoxGeometry(1, 1, 1), new THREE.MeshBasicMaterial({ color: accent.clone().multiplyScalar(PHONE_ISLAND_SHADE) }));
    this.phoneScreen = new THREE.Mesh(new THREE.PlaneGeometry(1, 1), new THREE.MeshBasicMaterial({ color: accent.clone().multiplyScalar(PHONE_SCREEN_SHADE) }));
    const glowCanvas = document.createElement("canvas");
    glowCanvas.width = glowCanvas.height = 64;
    const g = glowCanvas.getContext("2d");
    if (g) {
      const grad = g.createRadialGradient(32, 32, 0, 32, 32, 32);
      const [r, gg, b] = [accent.r, accent.g, accent.b].map((x) => Math.round(x * 255));
      grad.addColorStop(0, `rgba(${r},${gg},${b},.5)`);
      grad.addColorStop(1, `rgba(${r},${gg},${b},0)`);
      g.fillStyle = grad;
      g.fillRect(0, 0, 64, 64);
    }
    this.glow = new THREE.Sprite(
      new THREE.SpriteMaterial({ map: new THREE.CanvasTexture(glowCanvas), depthWrite: false, depthTest: false, transparent: true }),
    );
    this.glow.renderOrder = 1;
    this.glow.scale.set(0.38, 0.38, 1);
    const lineMat = () => new THREE.LineBasicMaterial({ color: new THREE.Color(lineColour), transparent: true });
    this.phoneLines = new THREE.LineSegments(new THREE.EdgesGeometry(new THREE.BoxGeometry(1, 1, 1)), lineMat());
    (this.phoneLines.material as THREE.LineBasicMaterial).clippingPlanes = [this.lip];
    this.lipLine = new THREE.LineSegments(new THREE.BufferGeometry().setFromPoints([new THREE.Vector3(-0.5, 0, 0), new THREE.Vector3(0.5, 0, 0)]), lineMat());
    this.phoneLines.visible = this.lipLine.visible = false;
    this.gl.localClippingEnabled = true;
    this.lip.set(UP_V, 1e6);
    for (const m of [this.phoneBody, this.phoneIsland, this.phoneScreen]) (m.material as THREE.MeshBasicMaterial).clippingPlanes = [this.lip];
    for (const m of [this.phoneBody, this.phoneIsland, this.phoneScreen, this.phoneLines, this.lipLine]) pullToCamera(m.material as THREE.Material, this.pocketPull);
    this.phone.add(this.phoneBody, this.phoneIsland, this.phoneScreen, this.glow, this.phoneLines, this.lipLine);
    this.scene.add(this.phone);

    this.placeModel();

    // Every shader now, the pocket's lines included, not in the first frame that needs one.
    this.phoneLines.visible = this.lipLine.visible = true;
    this.gl.compile(this.scene, this.camera);
    this.gl.compile(this.edgeScene, this.edgeCam);
    this.phoneLines.visible = this.lipLine.visible = false;
  }

  /** Loads the person and builds the renderer. */
  static async create(url: string, palette: Palette): Promise<FigureRenderer> {
    const gltf = await new GLTFLoader().loadAsync(url);
    return new FigureRenderer(gltf, palette);
  }

  private need(name: string): THREE.Bone {
    const b = this.bones.get(name);
    if (!b) throw new Error(`the figure has no bone ${name}`);
    return b;
  }

  /** Clip length (s), for the director. */
  clipLength(name: string): number {
    return this.clipSeconds.get(name) ?? 1.5;
  }

  /** Holds `name` at `time` alone (to measure a pose). */
  private settle(name: string, time = 0): void {
    this.mixer.stopAllAction();
    const a = this.actions.get(name);
    if (a) {
      a.reset();
      a.play();
      a.time = time;
    }
    this.mixer.update(0);
    this.model.updateMatrixWorld(true);
    // The next clip takes over from this one (never both at full weight).
    this.current = a ? { name: `settle:${name}`, action: a } : null;
  }

  /** Turns the mannequin to face −Z with its feet on the floor (its size is set by `setBody`). */
  private placeModel(): void {
    this.settle("Idle_Loop", 0.5);
    const r = this.need(B.upperR).getWorldPosition(this.v1).sub(this.need(B.upperL).getWorldPosition(this.v2));
    this.model.rotation.y = Math.atan2(r.z, r.x);
    this.facing = this.model.rotation.y;
    this.model.updateMatrixWorld(true);
  }

  /** Builds the person for a height and a phone (about 0.1 s: once per change). */
  setBody(heightCm: number, box: PhoneBox): void {
    if (this.body && this.body.heightCm === heightCm && sameBox(this.body.box, box)) return;
    if (this.body) {
      // The old room goes, with its geometry and materials (a new height builds a new one).
      for (const o of [this.body.room.desk, this.body.room.nook]) {
        this.scene.remove(o);
        disposeTree(o);
      }
      this.hiddenForEdges.length = 0;
      this.live = null;
      this.path = null;
    }
    // Size: standing, the person is `heightCm` tall (uniform scale: the arm's IK and the
    // capsules are rigid, a non-uniform scale would skew them).
    this.model.scale.setScalar(1);
    this.model.position.set(0, 0, 0);
    this.settle("Idle_Loop", 0.5);
    let bb = new THREE.Box3().setFromObject(this.model, true);
    const s = heightCm / 100 / Math.max(1e-6, bb.max.y - bb.min.y);
    this.model.scale.setScalar(s);
    this.model.updateMatrixWorld(true);
    bb = new THREE.Box3().setFromObject(this.model, true);
    this.model.position.y = -bb.min.y;
    this.seatedZ = this.model.position.z;
    this.model.updateMatrixWorld(true);

    // Seated: the pose everything is measured in.
    this.settle("Sitting_Idle_Loop", 0);
    const hip = this.need(B.hips).getWorldPosition(new THREE.Vector3());
    const room = buildRoom({ hip, heightM: heightCm / 100 }, this.palette);
    this.scene.add(room.desk, room.nook);
    for (const o of room.noEdge) this.hiddenForEdges.push(o);

    const capsules = this.fitBody();
    const at = (name: string) => fv(this.need(name).getWorldPosition(new THREE.Vector3()));
    const shoulder = at(B.upperR);
    const elbow = at(B.foreR);
    const wrist = at(B.handR);
    const rig = rigForHeight(heightCm, box);
    const byRig = (name: string) => capsules.filter((c) => RIG_CAPSULES[c.bone] === name);
    const headCap = byRig("head")[0];
    const thighCap = byRig("thigh_r")[0];
    if (!headCap || !thighCap) throw new Error("the figure's head or thigh has no capsule");
    const r = headCap.r;
    const hc = scaleMid(headCap);
    rig.shoulder = shoulder;
    rig.upper = len3(sub(elbow, shoulder));
    rig.fore = len3(sub(wrist, elbow));
    rig.body = capsules
      .filter((c) => RIG_CAPSULES[c.bone])
      .map((c) => ({ ...c, bone: RIG_CAPSULES[c.bone], a: [...c.a] as Vec3, b: [...c.b] as Vec3 }));
    rig.head = { c: hc, r };
    rig.eye = add(hc, [0, 0.25 * r, -0.94 * r]);
    rig.ear = add(hc, [r, -0.06 * r, 0.125 * r]);
    rig.deskY = room.deskY;
    rig.deskSpot = fv(room.deskSpot);
    const pocket = this.fitPocket(thighCap, box, heightCm);
    rig.pocket = { p: pocket.p, q: pocket.q };
    this.pocketHidden = pocket.hidden;

    // Head-local eye, ear and head centre: they follow the clip's head.
    const head = this.need(B.head);
    const inv = head.matrixWorld.clone().invert();
    const eyeLocal = tv(rig.eye, new THREE.Vector3()).applyMatrix4(inv);
    const earLocal = tv(rig.ear, new THREE.Vector3()).applyMatrix4(inv);
    const headLocal = tv(hc, new THREE.Vector3()).applyMatrix4(inv);
    const thigh = this.need(B.thighR);
    const pocketLocal = relative(this.worldPose(thigh), rig.pocket);

    // The arm's frames in this pose, and the bones' rotations relative to them.
    const middle = at(FINGER_BONES.middle[0]);
    const index = at(FINGER_BONES.index[0]);
    const pinky = at(FINGER_BONES.pinky[0]);
    const yU = unit(sub(elbow, shoulder));
    const yF = unit(sub(wrist, elbow));
    const zU = unit(sub(yF, scaleV(yU, dot3(yF, yU))));
    const U = basis(cross3(yU, zU), yU, zU);
    const yH = unit(sub(middle, wrist));
    const zH = unit(sub(sub(index, pinky), scaleV(yH, dot3(sub(index, pinky), yH))));
    const H = basis(cross3(yH, zH), yH, zH);
    const F = normalize(mul(fromTo(yH, yF), H));
    const off = (frame: Quat, b: THREE.Bone) => tq(normalize(mul(conj(frame), fq(b.getWorldQuaternion(this.q1)))), new THREE.Quaternion());

    const grip = rig.grips.portrait;
    const zero: FingerCurl = {
      ...grip,
      fingers: { index: [0, 0, 0], middle: [0, 0, 0], ring: [0, 0, 0], pinky: [0, 0, 0] },
      thumb: { ...grip.thumb, cmc: 0, mcp: 0, ip: 0 },
    };
    this.body = {
      heightCm,
      box: { ...box },
      rig,
      eyeLocal,
      earLocal,
      headLocal,
      pocketLocal,
      upperOff: off(U, this.need(B.upperR)),
      foreOff: off(F, this.need(B.foreR)),
      handOff: off(H, this.need(B.handR)),
      capsules,
      points: phonePoints(box),
      room,
      chairZ: room.chair.position.z,
      openCurl: blendCurl(grip, zero, 0.7),
    };
    this.live = null;
    this.path = null;
    this.lastAttach = null;
    this.setPhoneSize(box);
    // The key poses are solved once per person: now, not in the first frame of a change.
    keyPath("table", "hand", rig);
    // Drawn now (the GPU's first draw of the skinned person is slow, so not in a frame of a
    // change): the frame on screen again, with this person; before any frame, one unseen draw
    // (the canvas is hidden until the first frame sets its opacity).
    if (this.lastShown) this.render(this.lastShown.state, this.nowMs, 0, this.lastShown.glow);
    else {
      this.canvas.style.opacity = "0";
      this.draw(1);
    }
  }

  /** Path length between two scenes for this person (seconds), for the director. */
  pathSeconds(from: Scene, to: Scene): number {
    if (!this.body) return 1;
    return pathDuration(keyPath(from, to, this.body.rig));
  }

  /** The phone's heading at rest in a scene, for the director's re-zero. */
  restYaw(scene: Scene): number {
    if (!this.body) return 0;
    return yawOf(sceneGoal(this.body.rig, scene).q);
  }

  /** One capsule per bone from the seated, skinned mesh (the pose the rig is measured in). */
  private fitBody(): Capsule[] {
    const samples = new Map<string, BoneSample>();
    const v = new THREE.Vector3();
    for (const mesh of this.skins) {
      const geo = mesh.geometry;
      const pos = geo.attributes.position;
      const si = geo.attributes.skinIndex;
      const sw = geo.attributes.skinWeight;
      const bones = mesh.skeleton.bones;
      for (let i = 0; i < pos.count; i++) {
        let best = 0;
        let bw = -1;
        for (let k = 0; k < 4; k++) {
          const w = sw.getComponent(i, k);
          if (w > bw) {
            bw = w;
            best = si.getComponent(i, k);
          }
        }
        const b = bones[best];
        let s = samples.get(b.name);
        if (!s) {
          const child = b.children.find((c) => (c as THREE.Bone).isBone);
          s = {
            name: b.name,
            head: fv(b.getWorldPosition(new THREE.Vector3())),
            tail: child ? fv(child.getWorldPosition(new THREE.Vector3())) : null,
            vertices: [],
            bindQ: fq(b.getWorldQuaternion(new THREE.Quaternion())),
          };
          samples.set(b.name, s);
        }
        mesh.getVertexPosition(i, v);
        v.applyMatrix4(mesh.matrixWorld);
        s.vertices.push(fv(v));
      }
    }
    // A tail only toward a child that has a capsule of its own (else a sphere on the vertices).
    for (const s of samples.values()) {
      const b = this.bones.get(s.name);
      const child = b?.children.find((c) => (c as THREE.Bone).isBone && (samples.get(c.name)?.vertices.length ?? 0) >= 8);
      s.tail = child ? fv(child.getWorldPosition(new THREE.Vector3())) : null;
    }
    this.samples = samples;
    return fitCapsules([...samples.values()]);
  }

  /** The fitted bones' samples of the seated mesh (kept for the pocket's measure). */
  private samples = new Map<string, BoneSample>();

  /**
   * The phone in the front pocket, fitted to the drawn thigh (seated, where it is measured):
   * pocketPose's placement (along the thigh, screen to the leg, top toward the hip and tipped
   * out), moved up so its top is by the hip crease, then in or out along the thigh's normal so
   * only its top part is out of the trousers (`POCKET_SHOWN`). `hidden` is the share of its
   * length inside the leg.
   */
  private fitPocket(cap: Capsule, box: PhoneBox, heightCm: number): Goal & { hidden: number } {
    const verts = this.samples.get(cap.bone)?.vertices ?? [];
    const t = unit(sub(cap.b, cap.a));
    const length = len3(sub(cap.b, cap.a));
    /** The leg's surface radius around the axis at `s` along it, toward the radial `dir`. */
    const surface = (s: number, dir: Vec3): number => {
      const radii: number[] = [];
      for (const v of verts) {
        const d = sub(v, cap.a);
        const along = dot3(d, t);
        if (Math.abs(along - s) > 0.02) continue;
        const radial = sub(d, scaleV(t, along));
        const r = len3(radial);
        if (r > 1e-6 && dot3(radial, dir) / r > Math.cos((20 * Math.PI) / 180)) radii.push(r);
      }
      if (radii.length === 0) return cap.r;
      radii.sort((x, y) => x - y);
      return radii[Math.floor(radii.length * 0.75)];
    };
    /** How far a point is out of the leg's surface (+ out, − in). */
    const outside = (x: Vec3): number => {
      const d = sub(x, cap.a);
      const along = dot3(d, t);
      const radial = sub(d, scaleV(t, along));
      const r = len3(radial);
      return r - surface(along, scaleV(radial, 1 / Math.max(r, 1e-9)));
    };
    const base = pocketPose({ ...cap, bone: "thigh_r" }, box);
    const k = heightCm / 175;
    // Its centre 12 cm (scaled) down the thigh from the hip joint, clear of the pelvis.
    const s0 = dot3(sub(base.p, cap.a), t);
    const p0 = add(base.p, scaleV(t, Math.min(length * 0.5, 0.12 * k) - s0));
    // Out along the thigh's normal (at the phone's top) until only its top part is out of the
    // trousers: `POCKET_SHOWN` of its length, measured along the middle of its back face.
    const d0 = sub(add(p0, rotate(base.q, [0, box.h / 2, 0])), cap.a);
    const n = unit(sub(d0, scaleV(t, dot3(d0, t))));
    const N = 20;
    const hiddenAt = (c: Vec3) => {
      let inside = 0;
      for (let i = 0; i < N; i++) {
        const y = -box.h / 2 + ((i + 0.5) / N) * box.h;
        if (outside(add(c, rotate(base.q, [0, y, -box.d / 2]))) < 0) inside++;
      }
      return inside / N;
    };
    let lo = -0.03;
    let hi = 0.04;
    for (let i = 0; i < 24; i++) {
      const mid = (lo + hi) / 2;
      if (hiddenAt(add(p0, scaleV(n, mid))) > 1 - POCKET_SHOWN) lo = mid;
      else hi = mid;
    }
    const p = add(p0, scaleV(n, lo));
    return { p, q: base.q, hidden: hiddenAt(p) };
  }

  private worldPose(o: THREE.Object3D): Pose {
    o.getWorldPosition(this.v1);
    o.getWorldQuaternion(this.q1);
    return { p: fv(this.v1), q: fq(this.q1) };
  }

  private setPhoneSize(box: PhoneBox): void {
    this.phoneBody.scale.set(box.w, box.h, box.d);
    const isl = 0.4 * box.w;
    this.phoneIsland.scale.set(isl, isl, 0.0015);
    // Top-left seen from the back (+X in the phone's frame), inset from the edges.
    this.phoneIsland.position.set(box.w / 2 - 0.08 * box.w - isl / 2, box.h / 2 - 0.08 * box.w - isl / 2, -box.d / 2 - 0.00075);
    this.phoneScreen.scale.set(box.w - 0.003, box.h - 0.003, 1);
    this.phoneScreen.position.z = box.d / 2 + 0.0006;
    this.phoneLines.scale.set(box.w, box.h, box.d);
    // The lip across the phone's back (outward in the pocket), a little wider than the phone.
    this.lipLine.scale.set(1.5 * box.w, 1, 1);
    this.lipLine.position.set(0, box.h / 2 - POCKET_SHOWN * box.h, -box.d / 2 - 0.0005);
  }

  /** Draws the phone in the pocket (over the person, cut at the lip) or as any other object. */
  private setPocketDrawing(on: boolean): void {
    if (this.pocketDrawn === on) return;
    this.pocketDrawn = on;
    // The cut and the pull toward the camera are always in the shaders (so they never change
    // mid-run), out of the way unless pocketed.
    this.pocketPull.value = on ? POCKET_PULL_M : 0;
    if (!on) this.lip.set(UP_V, 1e6);
    this.phoneLines.visible = this.lipLine.visible = on;
  }

  resize(width: number, height: number): void {
    if (!(width > 0 && height > 0)) return;
    this.gl.setSize(width, height, false);
    this.camera.aspect = width / height;
    this.camera.updateProjectionMatrix();
    const pr = this.gl.getPixelRatio();
    this.normalTarget.setSize(Math.round(width * pr), Math.round(height * pr));
    (this.edgeMat.uniforms.res.value as THREE.Vector2).set(width * pr, height * pr);
    this.edgeMat.uniforms.px.value = 1.15 * pr;
  }

  // ---- every frame ----------------------------------------------------------------------

  /**
   * Draws one frame of `state`, `dt` seconds after the previous one. `glow` 0-1: the link.
   * `draw` false updates everything but issues no draw calls (the smoke page fast-forwards).
   */
  render(state: FrameState, nowMs: number, dt: number, glow = 1, draw = true): void {
    const body = this.body;
    if (!body) return;
    if (draw) this.lastShown = { state, glow };
    const t0 = performance.now();
    this.nowMs = nowMs;
    const step = Math.min(0.1, Math.max(0, dt));

    this.playBody(state.body, state.bodyProgress, step);
    this.model.visible = state.personVisible;
    this.personMat.opacity = this.xray ? 0.35 * state.personAlpha : state.personAlpha;
    this.personMat.depthWrite = !this.xray && state.personAlpha > 0.99;
    this.mixer.update(step);
    // Standing up, the person pushes the chair back, steps back from the desk (the clips stand
    // where they sat) and turns a little to the right, the front pocket toward the camera.
    const up = smooth(state.rise);
    this.model.position.z = this.seatedZ + STEP_BACK * up;
    this.model.rotation.y = this.facing + STAND_TURN * up;
    body.room.chair.position.z = body.chairZ + CHAIR_BACK * up;
    this.model.updateMatrixWorld(true);
    this.followHead(body);

    for (let i = 0; i < this.driven.length; i++) this.clipLocal[i].copy(this.driven[i].quaternion);
    this.updateBodyCapsules(body);

    // The arm (ours, where it counts) and where the phone is.
    const arm = state.arm;
    let pose: ArmPose | null = null;
    let curl: FingerCurl = body.openCurl;
    let liveGoal: Goal | null = null;
    if (arm.scene && arm.live > 0) {
      const r = this.liveArm(body, state, arm.scene, step);
      liveGoal = r.goal;
      pose = r.pose;
      curl = r.curl;
    } else {
      this.live = null;
    }
    if (arm.weight > 0 && arm.path) {
      const cache = this.pathFor(body, arm.path.from, arm.path.to);
      const s = cache.seconds > 0 ? Math.min(1, arm.pathT / cache.seconds) : 1;
      const keyAngles = samplePath(cache.keys, arm.pathT);
      const keyCurl = blendCurl(cache.curlA, cache.curlB, smooth(s));
      if (pose && arm.live < 1) {
        pose = armFromAngles(body.rig, blendAngles(keyAngles, pose, arm.live));
        curl = blendCurl(keyCurl, curl, arm.live);
      } else if (!pose) {
        pose = armFromAngles(body.rig, keyAngles);
        curl = keyCurl;
      }
      this.applyArm(body, pose, curl, arm.weight);
    }

    this.placePhone(body, state, pose, liveGoal);
    // How far the drawn phone is from where the drawn hand holds it (smoke page, report).
    // Only while the live hold drives both (`arm.live` > 0): on a key-pose path the phone is
    // carried where the hand took it, not at the grip's place.
    this.holdGap =
      state.phoneAttach === "hand" && pose && state.personVisible && state.arm.live > 0
        ? len3(sub(add(pose.wristP, rotate(pose.hand, curl.phone.p)), this.phonePose.p))
        : 0;
    this.lastAttach = state.phoneAttach;
    this.phone.visible = state.phoneVisible;
    // No glow through the trousers: in the pocket the phone shows only by its top edge.
    const pocketed = state.phoneAttach === "pocket";
    this.setPocketDrawing(pocketed);
    if (pocketed) {
      // The lip: across the phone, `POCKET_SHOWN` of it below its top; only the top is drawn.
      const top = this.v1.set(0, 1, 0).applyQuaternion(this.phone.quaternion);
      const at = this.v2.copy(top).multiplyScalar(this.phoneLines.scale.y * (0.5 - POCKET_SHOWN)).add(this.phone.position);
      this.lip.setFromNormalAndCoplanarPoint(top, at);
    }
    (this.glow.material as THREE.SpriteMaterial).opacity = pocketed ? POCKET_GLOW * glow : glow;

    // The places.
    body.room.desk.visible = state.room === "desk";
    body.room.computer.visible = state.computerVisible;
    body.room.nook.visible = state.room === "nook";

    this.placeCamera(body, state.view, state.rise);
    this.canvas.style.opacity = String(state.cutAlpha);
    if (draw) this.draw(state.personAlpha);
    if (draw && this.syncTiming) this.gl.getContext().finish();
    this.info.frameMs = performance.now() - t0;
  }

  /** Plays the body's clip: loops cross-fade into each other; a one-shot follows `progress`. */
  private playBody(name: string, progress: number | null, dt: number): void {
    const action = this.actions.get(name);
    if (!action) return;
    if (this.current?.name !== name) {
      const oneShot = progress !== null;
      action.reset();
      action.setLoop(oneShot ? THREE.LoopOnce : THREE.LoopRepeat, Infinity);
      action.clampWhenFinished = oneShot;
      action.enabled = true;
      action.setEffectiveTimeScale(oneShot ? 0 : 1);
      action.setEffectiveWeight(1);
      action.play();
      if (this.current) this.current.action.crossFadeTo(action, oneShot ? 0.2 : 0.35, false);
      this.current = { name, action };
    }
    if (progress !== null) action.time = progress * action.getClip().duration;
    void dt;
  }

  /** The rig's head, eye and ear follow the clip's head; the shoulder follows the clip. */
  private followHead(body: Body): void {
    const head = this.need(B.head).matrixWorld;
    const rig = body.rig;
    rig.eye = fv(this.v1.copy(body.eyeLocal).applyMatrix4(head));
    rig.ear = fv(this.v1.copy(body.earLocal).applyMatrix4(head));
    rig.head.c = fv(this.v1.copy(body.headLocal).applyMatrix4(head));
    rig.shoulder = fv(this.need(B.upperR).getWorldPosition(this.v1));
  }

  private updateBodyCapsules(body: Body): void {
    for (const c of body.capsules) {
      const b = this.bones.get(c.bone);
      if (!b) continue;
      b.getWorldPosition(this.v1);
      b.getWorldQuaternion(this.q1);
      let t = this.boneWorld.get(c.bone);
      if (!t) {
        t = { p: [0, 0, 0], q: [1, 0, 0, 0] };
        this.boneWorld.set(c.bone, t);
      }
      t.p[0] = this.v1.x;
      t.p[1] = this.v1.y;
      t.p[2] = this.v1.z;
      t.q[0] = this.q1.w;
      t.q[1] = this.q1.x;
      t.q[2] = this.q1.y;
      t.q[3] = this.q1.z;
    }
    updateCapsules(body.capsules, this.boneWorld);
  }

  /** The live arm in a held scene: the phone at the scene's place, the sensor's orientation. */
  private liveArm(body: Body, state: FrameState, scene: Scene, dt: number): { goal: Goal; pose: ArmPose; curl: FingerCurl } {
    const rig = body.rig;
    const rest = sceneGoal(rig, scene);
    const q = state.phoneQ ?? rest.q;
    const p = add(rest.p, state.shake);
    // Out of the body (the holding arm and hand aside): the push eases in (~100 ms), so a
    // change of side reads as a slide.
    const exclude = HOLDING_SET(body.capsules);
    let live = this.live;
    const fresh = !live || live.scene !== scene;
    const push = pushOut(body.points, body.box, { p, q }, body.capsules, exclude, live?.push);
    if (!live || fresh || state.snapped) {
      const goal = { p: add(p, push.t), q };
      const prev = live?.reach.prev ?? undefined;
      const grip = live?.reach.plan.grip ?? keyGripOf(scene);
      // A snap in the same scene: the drawn arm moves on from where it is (never jumps).
      const shown = live && !fresh ? prev : undefined;
      live = {
        scene,
        reach: new LiveReach(rig, goal, gripsFor(scene), this.nowMs, prev, grip, this.pathEndPlan(scene, state.snapped), shown),
        push,
        shown: [...push.t],
        shownVel: [0, 0, 0],
      };
      this.live = live;
    } else {
      live.push = push;
      for (let i = 0; i < 3; i++) {
        const [x, v] = springStep(live.shown[i], live.shownVel[i], push.t[i], dt, 40);
        live.shown[i] = x;
        live.shownVel[i] = v;
      }
    }
    const goal: Goal = { p: add(p, live.shown), q };
    // The hand follows; a new reach only when clearly better, and never twice for a still phone.
    const pose = live.reach.step(rig, goal, gripsFor(scene), this.nowMs, dt);
    return { goal, pose, curl: planCurl(rig, live.reach.plan) };
  }

  /**
   * The reach at the end of the key-pose path into `scene` (the hold starts there, no search
   * at the start of a change); none after a snap or without such a path.
   */
  private pathEndPlan(scene: Scene, snapped: boolean): ReachPlan | undefined {
    if (snapped || !this.body) return undefined;
    // After a cut (no path into it): the scene's own key pose (solved once per person).
    const keys = this.path?.key.endsWith(`>${scene}`) ? this.path.keys : keyPath("table", scene, this.body.rig);
    const end = keys[keys.length - 1];
    if (!end?.grip) return undefined;
    return settledPlan(end.grip, armFromAngles(this.body.rig, end.angles).swivel);
  }

  /** The key-pose path between two scenes, and the phone's hold at both ends. */
  private pathFor(body: Body, from: Scene, to: Scene): PathCache {
    const key = `${from}>${to}`;
    if (this.path?.key === key) return this.path;
    const keys = keyPath(from, to, body.rig);
    const held = (s: Scene) => s === "hand" || s === "ear";
    const gripA = keys[0]?.grip ?? null;
    const gripB = keys[keys.length - 1]?.grip ?? null;
    const curlA = held(from) && this.live ? planCurl(body.rig, this.live.reach.plan) : gripA ? body.rig.grips[gripA] : body.openCurl;
    this.path = {
      key,
      keys,
      seconds: pathDuration(keys),
      relA: held(from) ? curlA.phone : null,
      curlA,
      curlB: gripB && held(to) ? body.rig.grips[gripB] : body.openCurl,
      gripB: held(to) ? gripB : null,
    };
    return this.path;
  }

  /** Our arm and fingers on the bones, blended per joint with the clip's by `weight`. */
  private applyArm(body: Body, pose: ArmPose, curl: FingerCurl, weight: number): void {
    const setWorld = (b: THREE.Bone, world: THREE.Quaternion) => {
      (b.parent as THREE.Object3D).getWorldQuaternion(this.q2);
      b.quaternion.copy(this.q2.invert().multiply(world));
      b.updateMatrixWorld(true);
    };
    setWorld(this.need(B.upperR), tq(pose.upper, this.q1).multiply(body.upperOff));
    setWorld(this.need(B.foreR), tq(pose.fore, this.q1).multiply(body.foreOff));
    setWorld(this.need(B.handR), tq(pose.hand, this.q1).multiply(body.handOff));

    // Fingers: each phalanx along the grip's joint points (hand frame → scene).
    const pts = handPoints(body.rig.hand, curl);
    const hq = pose.hand;
    for (const f of [...FINGERS, "thumb"] as const) {
      const chain = pts.chains[f];
      const bones = this.fingerBones[f];
      for (let i = 0; i < bones.length && i + 1 < chain.length; i++) {
        const want = unit(rotate(hq, sub(chain[i + 1], chain[i])));
        const b = bones[i];
        b.updateMatrixWorld(true);
        const along = this.boneAxis(b);
        const turn = tq(fromTo(along, want), this.q1);
        b.getWorldQuaternion(this.q2);
        setWorld(b, turn.multiply(this.q2));
      }
    }

    if (weight < 1) {
      for (let i = 0; i < this.driven.length; i++) {
        // (Not slerpQuaternions(clip, own): it copies its first argument into the target first.)
        const own = this.q2.copy(this.driven[i].quaternion);
        this.driven[i].quaternion.copy(this.clipLocal[i]).slerp(own, weight);
      }
      this.need(B.upperR).updateMatrixWorld(true);
    }
  }

  /** A bone's direction (scene): toward its child bone, or its own +Y. */
  private boneAxis(b: THREE.Bone): Vec3 {
    const child = b.children.find((c) => (c as THREE.Bone).isBone);
    b.getWorldPosition(this.v1);
    if (child) {
      child.getWorldPosition(this.v2);
      return unit(fv(this.v2.sub(this.v1)));
    }
    b.getWorldQuaternion(this.q2);
    return unit(fv(this.v2.set(0, 1, 0).applyQuaternion(this.q2)));
  }

  private placePhone(body: Body, state: FrameState, arm: ArmPose | null, liveGoal: Goal | null): void {
    const rig = body.rig;
    const restQ = (scene: Scene) => sceneGoal(rig, scene).q;
    let pose: Pose;
    switch (state.phoneAttach) {
      case "desk":
        pose = restOn(fv(body.room.deskSpot), state.phoneQ ?? restQ("table"), body.box);
        break;
      case "sideTable":
        pose = restOn(fv(body.room.nookSpot), state.phoneQ ?? restQ("table"), body.box);
        break;
      case "pocket":
        // In the front pocket, moving with the thigh: most of it is inside the leg (the leg's
        // fill hides it), the top edge out of the opening.
        pose = compose(this.worldPose(this.need(B.thighR)), body.pocketLocal);
        break;
      default: {
        const hand: Pose | null = arm ? { p: arm.wristP, q: arm.hand } : null;
        if (!hand) {
          pose = liveGoal ?? this.phonePose;
          break;
        }
        // Picked up from the desk or the pocket: keep it where it was, in the hand.
        if (this.lastAttach !== "hand" && this.path && this.path.relA === null) {
          this.path.relA = relative(hand, this.phonePose);
        }
        const p = this.path;
        let rel: Pose;
        if (state.arm.path && p) {
          const s = p.seconds > 0 ? Math.min(1, state.arm.pathT / p.seconds) : 1;
          const relA = p.relA ?? (this.live ? planCurl(rig, this.live.reach.plan).phone : rig.grips.portrait.phone);
          const relB = p.gripB ? rig.grips[p.gripB].phone : relA;
          rel = mixPose(relA, relB, smooth(s / 0.4));
          if (!p.gripB) {
            // Putting it down: it goes where it will lie, in the last 40 % of the path.
            const end = state.scene === "pocket" ? "pocket" : "desk";
            const target =
              end === "pocket"
                ? compose(this.worldPose(this.need(B.thighR)), body.pocketLocal)
                : restOn(fv(body.room.deskSpot), state.phoneQ ?? restQ("table"), body.box);
            const lastHand = armFromAngles(rig, p.keys[p.keys.length - 1].angles);
            const relEnd = relative({ p: lastHand.wristP, q: lastHand.hand }, target);
            rel = mixPose(relA, relEnd, smooth((s - 0.6) / 0.4));
          }
        } else {
          rel = this.live ? planCurl(rig, this.live.reach.plan).phone : rig.grips.portrait.phone;
        }
        pose = compose(hand, rel);
        if (liveGoal && state.arm.live > 0) pose = mixPose(pose, liveGoal, state.arm.live);
      }
    }
    this.phonePose = pose;
    tv(pose.p, this.phone.position);
    tq(pose.q, this.phone.quaternion);
  }

  /** Dev only (smoke page): magnify around the phone. 1: the normal framing. */
  zoom = 1;
  /** Dev only (smoke page): see through the person. */
  xray = false;
  /** Dev only (smoke page): wait for the GPU before timing a frame. */
  syncTiming = false;

  /** Dev only (smoke page): where the drawn elbow, wrist and phone are now. */
  probe(): { elbow: Vec3; wrist: Vec3; phone: Vec3; holdGap: number } {
    return {
      holdGap: this.holdGap,
      elbow: fv(this.need(B.foreR).getWorldPosition(new THREE.Vector3())),
      wrist: fv(this.need(B.handR).getWorldPosition(new THREE.Vector3())),
      phone: fv(this.phone.position),
    };
  }

  private placeCamera(body: Body, view: { from: View; to: View; k: number }, rise: number): void {
    const a = body.room.cameras[view.from];
    const b = body.room.cameras[view.to];
    this.camP.lerpVectors(a.p, b.p, view.k);
    this.camT.lerpVectors(a.t, b.t, view.k);
    const personShare = (view.from === "person" ? 1 - view.k : 0) + (view.to === "person" ? view.k : 0);
    riseCamera(this.camP, this.camT, rise * personShare, body.room);
    if (this.zoom !== 1) {
      this.camT.copy(this.phone.position);
      if (this.camera.fov !== 30 / this.zoom) {
        this.camera.fov = 30 / this.zoom;
        this.camera.updateProjectionMatrix();
      }
    }
    this.camera.position.copy(this.camP);
    this.camera.lookAt(this.camT);
  }

  private draw(personAlpha: number): void {
    const gl = this.gl;
    // Pass 1: normals and depth for the lines (no edges for shadows, the glow and the screen).
    const hidden = this.hiddenForEdges;
    const shown: THREE.Object3D[] = [];
    for (const o of [...hidden, this.glow, this.phoneScreen]) {
      if (o.visible) {
        o.visible = false;
        shown.push(o);
      }
    }
    const modelShown = this.model.visible;
    if (personAlpha < 0.5) this.model.visible = false;
    const phoneShown = this.phone.visible;
    if (this.pocketDrawn) this.phone.visible = false;
    this.scene.overrideMaterial = this.normalMat;
    gl.setRenderTarget(this.normalTarget);
    gl.setClearColor(0x000000, 0);
    gl.clear();
    gl.render(this.scene, this.camera);
    this.scene.overrideMaterial = null;
    gl.setRenderTarget(null);
    for (const o of shown) o.visible = true;
    this.model.visible = modelShown;
    // Pass 2: the flat fills, then the lines over them.
    gl.render(this.scene, this.camera);
    gl.autoClear = false;
    gl.render(this.edgeScene, this.edgeCam);
    // In the pocket: the phone last, over everything, cut at the lip.
    this.phone.visible = phoneShown;
    if (this.pocketDrawn && phoneShown) gl.render(this.phone, this.camera);
    gl.autoClear = true;
  }

  /**
   * Frees everything: the scene's geometries, materials and textures (the glow's canvas
   * texture), the person's material, the lines' pass and its depth texture, and the context
   * itself (pairing unmounts and remounts the figure: contexts must not pile up).
   */
  dispose(): void {
    this.mixer.stopAllAction();
    this.mixer.uncacheRoot(this.model);
    for (const sk of this.skins) sk.skeleton.dispose();
    disposeTree(this.scene);
    disposeTree(this.edgeScene);
    this.personMat.dispose();
    this.normalMat.dispose();
    this.edgeMat.dispose();
    this.normalTarget.depthTexture?.dispose();
    this.normalTarget.dispose();
    this.gl.renderLists.dispose();
    this.gl.forceContextLoss();
    this.gl.dispose();
  }
}

// ---- helpers ------------------------------------------------------------------------------

/**
 * Moves a material's depth (only) `pull.value` metres toward the camera along the view ray:
 * the drawing lands on the same pixels, the clip planes see the real position.
 */
function pullToCamera(mat: THREE.Material, pull: { value: number }): void {
  mat.onBeforeCompile = (shader) => {
    shader.uniforms.uPull = pull;
    shader.vertexShader = shader.vertexShader
      .replace("void main() {", "uniform float uPull;\nvoid main() {")
      .replace(
        "#include <clipping_planes_vertex>",
        "#include <clipping_planes_vertex>\n\tmvPosition.xyz += normalize( - mvPosition.xyz ) * uPull;\n\tgl_Position = projectionMatrix * mvPosition;",
      );
  };
  mat.customProgramCacheKey = () => "pull-to-camera";
}

/** Frees the GPU side of everything under `root`: geometries, materials and their textures. */
function disposeTree(root: THREE.Object3D): void {
  root.traverse((o) => {
    const m = o as THREE.Mesh;
    if (!m.geometry && !m.material) return;
    m.geometry?.dispose();
    const mats = Array.isArray(m.material) ? m.material : m.material ? [m.material] : [];
    for (const mat of mats) {
      for (const v of Object.values(mat)) if (v instanceof THREE.Texture) v.dispose();
      mat.dispose();
    }
  });
}

const len3 = (a: Vec3) => Math.hypot(a[0], a[1], a[2]);
const dot3 = (a: Vec3, b: Vec3) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
const cross3 = (a: Vec3, b: Vec3): Vec3 => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
const scaleV = (a: Vec3, s: number): Vec3 => [a[0] * s, a[1] * s, a[2] * s];
const scaleMid = (c: Capsule): Vec3 => scaleV(add(c.a, c.b), 0.5);

/** A rotation from its three axes (columns). */
function basis(x: Vec3, y: Vec3, z: Vec3): Quat {
  const m = new THREE.Matrix4().makeBasis(tv(x, new THREE.Vector3()), tv(y, new THREE.Vector3()), tv(z, new THREE.Vector3()));
  return fq(new THREE.Quaternion().setFromRotationMatrix(m));
}

function sameBox(a: PhoneBox, b: PhoneBox): boolean {
  return a.w === b.w && a.h === b.h && a.d === b.d;
}

const holdingCache = new WeakMap<Capsule[], Set<string>>();
/** The capsules of the holding arm and hand. */
function HOLDING_SET(caps: Capsule[]): Set<string> {
  let s = holdingCache.get(caps);
  if (!s) {
    s = new Set(caps.map((c) => c.bone).filter((n) => HOLDING.test(n)));
    holdingCache.set(caps, s);
  }
  return s;
}

/** The grip of a held scene's key pose. */
function keyGripOf(scene: Scene): GripId {
  return scene === "ear" ? "ear" : "portrait";
}



/**
 * The phone lying on a surface at `spot` with orientation `q` (as-is): its lowest point on the
 * surface, so a tilted reading never sinks it into the desk.
 */
function restOn(spot: Vec3, q: Quat, box: PhoneBox): Pose {
  const half: Vec3 = [box.w / 2, box.h / 2, box.d / 2];
  let below = 0;
  for (let i = 0; i < 3; i++) {
    const axis: Vec3 = [0, 0, 0];
    axis[i] = 1;
    below += Math.abs(rotate(q, axis)[1]) * half[i];
  }
  return { p: [spot[0], spot[1] + below, spot[2]], q };
}

