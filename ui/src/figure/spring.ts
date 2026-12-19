// Critically damped springs: the only way a reach's choices (elbow swivel, grip) move.
//
// The step is the exact closed-form solution of x'' = −2ωx' − ω²(x − target) over `dt`, so the
// result does not depend on the frame rate (one 100 ms step equals ten 10 ms steps) and never
// overshoots a target approached from rest.

/** Stiffness of every reach spring (rad/s): about 95 % of the way in 0.4 s. */
export const OMEGA = 12;

/** One exact step of a critically damped spring: the new value and velocity. */
export function springStep(
  x: number,
  v: number,
  target: number,
  dt: number,
  omega = OMEGA,
): [number, number] {
  if (!(dt > 0) || !Number.isFinite(dt)) return [x, v];
  const e = x - target;
  const k = v + omega * e;
  const decay = Math.exp(-omega * dt);
  return [target + (e + k * dt) * decay, (v - omega * k * dt) * decay];
}

/** The same for an angle: the target is taken the short way round from `x`. */
export function angleSpringStep(
  x: number,
  v: number,
  target: number,
  dt: number,
  omega = OMEGA,
): [number, number] {
  const near = target + 2 * Math.PI * Math.round((x - target) / (2 * Math.PI));
  return springStep(x, v, near, dt, omega);
}
