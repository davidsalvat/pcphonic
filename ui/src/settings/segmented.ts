/** The radio-group keyboard pattern: where `key` moves the choice from `current` among `count`
    options (arrows wrap; Home and End jump), or null when the key is not one of them. */
export function moveIndex(current: number, key: string, count: number): number | null {
  if (count <= 0) return null;
  switch (key) {
    case "ArrowRight":
    case "ArrowDown":
      return (current + 1) % count;
    case "ArrowLeft":
    case "ArrowUp":
      return (current - 1 + count) % count;
    case "Home":
      return 0;
    case "End":
      return count - 1;
    default:
      return null;
  }
}
