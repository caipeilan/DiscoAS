import type { GuiSettings, Preferences } from "../../types";

export function samePreferences(a: Preferences, b: Preferences) {
  const { sources: _a, sourceStars: _starsA, ...left } = a;
  const { sources: _b, sourceStars: _starsB, ...right } = b;
  return JSON.stringify(left) === JSON.stringify(right);
}
export function sameGuiPreferences(a: GuiSettings, b: GuiSettings) {
  if (Boolean(a.followSystemTheme) !== Boolean(b.followSystemTheme)) return false;
  const keys: Array<keyof GuiSettings> = [
    "skin",
    "nightMode",
    "discoveryCardScale",
    "cancelButtonScale",
    "replacementButtonScale",
    "discoveryBarScale",
    "mainWindowScale",
    "playbackCoverScale",
    "fontFamily",
    "fontSize",
    "language",
    "card",
    "cancelButton",
    "setting",
    "cardNightMode",
    "cancelButtonNightMode",
    "settingNightMode",
  ];
  return keys.every((key) => JSON.stringify(a[key]) === JSON.stringify(b[key]));
}
