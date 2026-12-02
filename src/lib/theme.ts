import { useSyncExternalStore } from "react"
import { t } from "@/i18n"

/**
 * The launcher's look. The choice is kept in the browser's local storage, so it needs no settings
 * change in the backend. Every colour lives in src/styles.css under a `data-theme` attribute.
 */
export const THEMES = [{ id: "dark" }, { id: "light" }, { id: "calm" }] as const

export type Theme = (typeof THEMES)[number]["id"] | "paws"

/** A look's name in the current language ("Dark"). */
export const themeLabel = (theme: Theme) => t(`format.theme.${theme}`)

const THEME_KEY = "vilauncher.theme"
const PAWS_KEY = "vilauncher.paws"

function readSaved(key: string) {
  try { return localStorage.getItem(key) } catch { return null }
}

function save(key: string, value: string) {
  try { localStorage.setItem(key, value) } catch { /* The look still works for this session. */ }
}

let unlocked = readSaved(PAWS_KEY) === "1"

const readTheme = (): Theme => {
  const saved = readSaved(THEME_KEY)
  if (saved === "paws" && unlocked) return "paws"
  return THEMES.some((theme) => theme.id === saved) ? (saved as Theme) : "dark"
}

let current: Theme = readTheme()
const listeners = new Set<() => void>()

function apply() {
  document.documentElement.dataset.theme = current
  listeners.forEach((listener) => listener())
}

apply()

export function setTheme(theme: Theme) {
  current = theme
  save(THEME_KEY, theme)
  apply()
}

/** The hidden theme. Seven clicks on the logo unlock it; it then appears in Settings → Appearance. */
export function unlockPaws() {
  unlocked = true
  save(PAWS_KEY, "1")
  setTheme("paws")
}

export function pawsUnlocked() {
  return unlocked
}

function subscribe(listener: () => void) {
  listeners.add(listener)
  return () => listeners.delete(listener)
}

/** The current theme, updated when it changes. */
export function useTheme(): Theme {
  return useSyncExternalStore(subscribe, () => current, () => "dark")
}
