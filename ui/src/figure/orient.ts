// Orientation of the drawn phone: an exact change of frame, nothing else.
//
// Frames (all right-handed):
// - Device (Android): X toward the right edge, Y toward the top edge, Z out of the screen.
// - World (Android game rotation vector): Z up, X and Y horizontal. Y is only roughly north
//   and drifts, which is why the heading is re-zeroed (`yawZero`).
// - Scene (three.js): Y up, the user faces −Z (the desk and computer are at −Z, the user and
//   the camera at +Z). World X → scene X, world Y → scene −Z, world Z → scene Y: a rotation
//   of −90° about X.
//
// A reading `q` rotates device vectors into the world. Its scene orientation is
//   deviceToScene(q, yawZero) = Yaw(−yawZero) · C · q
// where C is the fixed world → scene rotation and Yaw(a) turns by `a` radians about scene up
// (+Y, counter-clockwise seen from above). `yawZero` is the heading to remove: the yaw (in that
// sense) that should become "facing the computer". Pass `yawOf(deviceToScene(q, 0))` of a
// reference reading to make that reading's heading 0. No clamping and no filtering: the map is
// invertible (`sceneToDevice`).

/** Unit quaternion [w, x, y, z], same layout as `PoseReading.quat`. */
export type Quat = [number, number, number, number];
export type Vec3 = [number, number, number];

export function mul(a: Quat, b: Quat): Quat {
  const [aw, ax, ay, az] = a;
  const [bw, bx, by, bz] = b;
  return [
    aw * bw - ax * bx - ay * by - az * bz,
    aw * bx + ax * bw + ay * bz - az * by,
    aw * by - ax * bz + ay * bw + az * bx,
    aw * bz + ax * by - ay * bx + az * bw,
  ];
}

export function conj(q: Quat): Quat {
  return [q[0], -q[1], -q[2], -q[3]];
}

export function normalize(q: Quat): Quat {
  const n = Math.hypot(q[0], q[1], q[2], q[3]);
  if (!(n > 0) || !Number.isFinite(n)) return [1, 0, 0, 0];
  return [q[0] / n, q[1] / n, q[2] / n, q[3] / n];
}

/** Rotates `v` by the unit quaternion `q`. */
export function rotate(q: Quat, v: Vec3): Vec3 {
  const r = mul(mul(q, [0, v[0], v[1], v[2]]), conj(q));
  return [r[1], r[2], r[3]];
}

/** Rotation of `angle` radians about the unit `axis` (right-hand rule). */
export function fromAxisAngle(axis: Vec3, angle: number): Quat {
  const s = Math.sin(angle / 2);
  return [Math.cos(angle / 2), axis[0] * s, axis[1] * s, axis[2] * s];
}

/** World (Z up) → scene (Y up, user faces −Z): −90° about X. */
const WORLD_TO_SCENE: Quat = fromAxisAngle([1, 0, 0], -Math.PI / 2);

function yaw(angle: number): Quat {
  return fromAxisAngle([0, 1, 0], angle);
}

/**
 * The device direction whose horizontal projection defines the heading: half screen normal,
 * half bottom edge (device Z − Y). Its projection onto the plane level with the floor is the
 * screen normal when the phone stands upright (either way up) and the bottom edge when it
 * lies flat (either face), so both common poses have a steady heading of 0 when they face the
 * user. A heading that is continuous for every orientation cannot exist (the yaw circle bundle
 * over the up direction is not trivial), so the one unstable pose is put where a phone rarely
 * is: this direction vertical, i.e. tilted 45° between "screen up" and "top edge down" (or the
 * opposite). Upright landscape facing the user reads as ±45°.
 */
const HEADING_REF: Vec3 = [0, -Math.SQRT1_2, Math.SQRT1_2];

/**
 * Heading of a scene orientation, in (−π, π]: the angle about scene up (+Y, counter-clockwise
 * seen from above) of `HEADING_REF`'s horizontal projection, 0 toward the user (+Z). Turning
 * the scene orientation by `a` about +Y adds `a`. 0 at the singular pose.
 */
export function yawOf(q: Quat): number {
  const [x, , z] = rotate(q, HEADING_REF);
  if (Math.hypot(x, z) < 1e-12) return 0;
  return Math.atan2(x, z);
}

/**
 * The phone's scene orientation for a game-rotation-vector reading. `noYaw` (the phone's
 * flag that its heading means nothing) removes the reading's own heading and ignores
 * `yawZero`: the phone always faces the computer.
 */
export function deviceToScene(q: Quat, yawZero: number, noYaw = false): Quat {
  const s = mul(WORLD_TO_SCENE, q);
  const heading = noYaw ? yawOf(s) : yawZero;
  return mul(yaw(-heading), s);
}

/** Exact inverse of `deviceToScene(·, yawZero)` (without `noYaw`). */
export function sceneToDevice(s: Quat, yawZero: number): Quat {
  return mul(conj(WORLD_TO_SCENE), mul(yaw(yawZero), s));
}
