// Line icons on a 24 grid, drawn with `stroke="currentColor"`, round caps and joins. The top row
// uses them at 18 px with a 1.8 stroke; the mic button at 28 px with a 2 stroke.
import type { Route } from "../bridge/types";

export const ROUTE_ICON: Record<Route, string> = {
  wifi: "M2.5 9a14 14 0 0 1 19 0M5.5 12.5a9.5 9.5 0 0 1 13 0M8.5 16a5 5 0 0 1 7 0M12 19.5h.01",
  cable: "M9 2.5v4M15 2.5v4M7 6.5h10v4.5a5 5 0 0 1-10 0zM12 16v5.5",
};

/** Two sliders: settings. */
export const SETTINGS_ICON = "M4 8h9M17 8h3M4 16h3M11 16h9M17 8a2 2 0 1 1-4 0a2 2 0 1 1 4 0M11 16a2 2 0 1 1-4 0a2 2 0 1 1 4 0";

export const MIC_ICON = "M12 2.5a3 3 0 0 1 3 3v6a3 3 0 0 1-6 0v-6a3 3 0 0 1 3-3ZM5 10.5a7 7 0 0 0 14 0M12 17.5V21";
export const MIC_SLASH = "M4 3l16 18";
