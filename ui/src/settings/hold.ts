/** Press-and-hold for "Comparar": `on` once when pressed, `off` once when let go, however many
    of the release paths fire (pointer up, cancel, leave, blur, unmount). */
export function holdToCompare(send: (on: boolean) => void) {
  let held = false;
  return {
    press() {
      if (held) return;
      held = true;
      send(true);
    },
    release() {
      if (!held) return;
      held = false;
      send(false);
    },
    get held() {
      return held;
    },
  };
}
