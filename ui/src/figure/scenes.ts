// The places the figure is drawn in (ported from mockup v8): the desk corner (desk, chair,
// computer, keyboard, mouse, mug) and, somewhere else at home, a side table with a plant and a
// book. Flat fills only; the line-art pass draws their edges. Also the camera's framings.
//
// Scene frame (as everywhere in the figure): Y up, metres, the person seated facing −Z, so the
// desk and the computer are at −Z and the person's right is +X.

import * as THREE from "three";
import type { View } from "./director";
import { DEFAULT_PALETTE, type Palette } from "./palette";

/** Where the room is built around: the seated person's hips. */
export interface Anchors {
  /** The hips of the seated person. */
  hip: THREE.Vector3;
  /** The person's height (m): the furniture keeps its size, the camera follows the person. */
  heightM: number;
}

export interface Room {
  /** The desk corner: desk, chair, computer and the rest. */
  desk: THREE.Group;
  /** The chair (it rolls back when the person stands). */
  chair: THREE.Group;
  /** The computer alone (hidden when "far"). */
  computer: THREE.Group;
  /** The side table somewhere else at home. */
  nook: THREE.Group;
  /** Desk top height, and the phone's resting spot on it (its centre on the surface). */
  deskY: number;
  deskSpot: THREE.Vector3;
  /** Side table top height, and the phone's spot on it. */
  nookY: number;
  nookSpot: THREE.Vector3;
  /** Objects that get no edges (shadows, the screen glow). */
  noEdge: THREE.Object3D[];
  /** Camera position and target per framing. */
  cameras: Record<View, { p: THREE.Vector3; t: THREE.Vector3 }>;
  /** The person framing while standing (`riseCamera`). */
  standing: { p: THREE.Vector3; t: THREE.Vector3 };
}


function shadow(r: number, noEdge: THREE.Object3D[], colour: string): THREE.Mesh {
  const m = new THREE.Mesh(
    new THREE.CircleGeometry(r, 48),
    new THREE.MeshBasicMaterial({ color: new THREE.Color(colour), transparent: true, opacity: 0.16, depthWrite: false }),
  );
  m.rotation.x = -Math.PI / 2;
  noEdge.push(m);
  return m;
}

/** Builds the desk corner around the seated person and the side table far from it. */
export function buildRoom(a: Anchors, palette: Palette = DEFAULT_PALETTE): Room {
  const fill = new THREE.Color(palette.fill);
  const fill2 = new THREE.Color(palette.fill2);
  const screenFill = new THREE.Color(palette.screen);
  const solid = (geo: THREE.BufferGeometry, c: THREE.Color = fill) => new THREE.Mesh(geo, new THREE.MeshBasicMaterial({ color: c }));
  const box = (w: number, h: number, d: number, c: THREE.Color = fill) => solid(new THREE.BoxGeometry(w, h, d), c);
  const cyl = (r1: number, r2: number, h: number, c: THREE.Color = fill, seg = 32) =>
    solid(new THREE.CylinderGeometry(r1, r2, h, seg), c);
  const noEdge: THREE.Object3D[] = [];
  const hip = a.hip;
  const seatY = hip.y - 0.1;
  const deskY = seatY + 0.3;
  const deskZ = hip.z - 0.62;

  const desk = new THREE.Group();
  // Chair under the person: seat, column, five legs on castors.
  const chair = new THREE.Group();
  {
    const seat = cyl(0.23, 0.22, 0.06, fill2);
    seat.position.y = seatY - 0.03;
    chair.add(seat);
    const column = cyl(0.025, 0.025, seatY - 0.14);
    column.position.y = (seatY - 0.14) / 2 + 0.08;
    chair.add(column);
    for (let i = 0; i < 5; i++) {
      const ang = (i / 5) * Math.PI * 2 + 0.3;
      const leg = box(0.26, 0.03, 0.04, fill2);
      leg.position.set(Math.cos(ang) * 0.13, 0.07, Math.sin(ang) * 0.13);
      leg.rotation.y = -ang;
      chair.add(leg);
      const wheel = solid(new THREE.SphereGeometry(0.028, 12, 8));
      wheel.position.set(Math.cos(ang) * 0.25, 0.03, Math.sin(ang) * 0.25);
      chair.add(wheel);
    }
    chair.position.set(hip.x, 0, hip.z + 0.02);
  }
  desk.add(chair);

  const table = new THREE.Group();
  const computer = new THREE.Group();
  {
    const top = box(1.5, 0.035, 0.72, fill2);
    top.position.set(0, deskY - 0.0175, 0);
    table.add(top);
    for (const sx of [-1, 1]) {
      const leg = box(0.045, deskY - 0.035, 0.62);
      leg.position.set(sx * 0.7, (deskY - 0.035) / 2, 0);
      table.add(leg);
    }
    // The computer at the far side of the desk, its screen toward the person.
    const monitor = box(0.62, 0.37, 0.025);
    monitor.position.set(0, deskY + 0.28, -0.25);
    computer.add(monitor);
    const screen = solid(new THREE.PlaneGeometry(0.58, 0.33), screenFill);
    screen.position.set(0, deskY + 0.28, -0.237);
    computer.add(screen);
    const stand = box(0.05, 0.13, 0.04);
    stand.position.set(0, deskY + 0.065, -0.27);
    computer.add(stand);
    const base = box(0.22, 0.012, 0.16);
    base.position.set(0, deskY + 0.006, -0.27);
    computer.add(base);
    table.add(computer);
    const keyboard = box(0.42, 0.018, 0.13);
    keyboard.position.set(-0.06, deskY + 0.009, 0.1);
    table.add(keyboard);
    const mouse = solid(new THREE.SphereGeometry(0.03, 16, 10));
    mouse.scale.set(1, 0.45, 1.5);
    mouse.position.set(0.55, deskY + 0.012, 0.1);
    table.add(mouse);
    const mug = cyl(0.035, 0.032, 0.09);
    mug.position.set(-0.55, deskY + 0.045, -0.05);
    table.add(mug);
    table.position.set(hip.x, 0, deskZ);
  }
  desk.add(table);
  const deskShadow = shadow(0.9, noEdge, palette.shadow);
  deskShadow.position.set(hip.x, 0.002, hip.z - 0.35);
  desk.add(deskShadow);

  // The side table, out of sight of the desk corner.
  const nookY = 0.55;
  const nook = new THREE.Group();
  {
    const top = cyl(0.3, 0.3, 0.03, fill2, 48);
    top.position.y = nookY - 0.015;
    nook.add(top);
    const leg = cyl(0.03, 0.04, nookY - 0.03);
    leg.position.y = (nookY - 0.03) / 2;
    nook.add(leg);
    const foot = cyl(0.18, 0.2, 0.025, fill2, 40);
    foot.position.y = 0.0125;
    nook.add(foot);
    const pot = cyl(0.06, 0.045, 0.1);
    pot.position.set(-0.16, nookY + 0.05, -0.08);
    nook.add(pot);
    for (let i = 0; i < 5; i++) {
      const leaf = solid(new THREE.ConeGeometry(0.025, 0.16, 8));
      leaf.position.set(-0.16 + Math.cos(i * 1.3) * 0.025, nookY + 0.165, -0.08 + Math.sin(i * 1.3) * 0.025);
      leaf.rotation.set(Math.sin(i * 1.3) * 0.4, 0, -Math.cos(i * 1.3) * 0.4);
      nook.add(leaf);
    }
    const book = box(0.17, 0.03, 0.12, fill2);
    book.position.set(0.14, nookY + 0.015, -0.13);
    book.rotation.y = 0.3;
    nook.add(book);
    const sh = shadow(0.4, noEdge, palette.shadow);
    sh.position.y = 0.002;
    nook.add(sh);
  }
  const nookPos = new THREE.Vector3(hip.x + 4, 0, hip.z);
  nook.position.copy(nookPos);
  nook.visible = false;

  const deskSpot = new THREE.Vector3(hip.x + 0.3, deskY, hip.z - 0.45);
  const nookSpot = new THREE.Vector3(nookPos.x + 0.02, nookY, nookPos.z + 0.1);

  // Framings (mockup v8): three-quarter back view of the person; the desk alone from beside
  // the chair, the person out of the frame; the side table alone.
  const k = a.heightM / 1.72;
  const cameras: Room["cameras"] = {
    person: {
      p: new THREE.Vector3(hip.x + 1.55, 1.7 * k, hip.z + 2.75),
      t: new THREE.Vector3(hip.x - 0.42, 0.92 * k, hip.z - 0.3),
    },
    table: {
      p: new THREE.Vector3(deskSpot.x + 0.95, deskY + 0.62, deskSpot.z + 0.5),
      t: new THREE.Vector3(deskSpot.x - 0.38, deskY + 0.1, deskSpot.z - 0.18),
    },
    far: {
      p: new THREE.Vector3(nookPos.x + 0.55, nookY + 0.8, nookPos.z + 1.5),
      t: new THREE.Vector3(nookPos.x - 0.3, nookY + 0.05, nookPos.z),
    },
  };

  // Standing (the pocket): round to the person's right side, so the front pocket shows.
  const standing = {
    p: new THREE.Vector3(hip.x + 2.4 * k, 1.35 * k, hip.z + 1.1 * k),
    t: new THREE.Vector3(hip.x - 0.1, 1.07 * k, hip.z + 0.05),
  };

  return { desk, chair, computer, nook, deskY, deskSpot, nookY, nookSpot, noEdge, cameras, standing };
}

/** The person framing moving round to the standing one as the person stands (`rise` 0-1). */
export function riseCamera(p: THREE.Vector3, t: THREE.Vector3, rise: number, room: Room): void {
  if (rise <= 0) return;
  const r = rise * rise * (3 - 2 * rise);
  p.lerp(room.standing.p, r);
  t.lerp(room.standing.t, r);
}
