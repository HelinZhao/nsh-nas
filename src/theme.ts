import { setColorScheme, signal, Storage } from "nsh";

export type ThemeMode = "system" | "light" | "dark";

/** The user's saved preference; the effective colors follow `colorScheme()`. */
export const themeMode = signal<ThemeMode>("system");

export function applyTheme(mode: ThemeMode) {
  themeMode.set(mode);
  setColorScheme(mode);
}

/** Restore the saved appearance; first launch and legacy values fall back to system. */
export async function restoreTheme() {
  let mode: ThemeMode = "system";
  try {
    const saved = await Storage.getItem("appearance");
    if (saved === "light" || saved === "dark" || saved === "system") mode = saved;
  } catch {
    // Storage is optional; system appearance is the safe default.
  }
  applyTheme(mode);
}

export function chooseTheme(mode: ThemeMode) {
  applyTheme(mode);
  void Storage.setItem("appearance", mode).catch(() => {});
}
