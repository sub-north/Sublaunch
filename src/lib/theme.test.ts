import { afterEach, expect, test, vi } from "vitest"

vi.mock("@/i18n", () => ({ t: (key: string) => key }))

afterEach(() => {
  vi.unstubAllGlobals()
  vi.resetModules()
})

test("the default dark look boots and remains selectable if storage is blocked", async () => {
  const dataset: Record<string, string> = {}
  vi.stubGlobal("document", { documentElement: { dataset } })
  vi.stubGlobal("localStorage", {
    getItem: () => { throw Error("Storage blocked") },
    setItem: () => { throw Error("Storage blocked") },
  })

  const theme = await import("./theme")
  expect(dataset.theme).toBe("dark")
  theme.setTheme("calm")
  expect(dataset.theme).toBe("calm")
  expect(theme.pawsUnlocked()).toBe(false)
  theme.unlockPaws()
  expect(theme.pawsUnlocked()).toBe(true)
  expect(dataset.theme).toBe("paws")
})

test("keeps an existing saved light look and writes on selection", async () => {
  const dataset: Record<string, string> = {}
  const values = new Map([["vilauncher.theme", "light"]])
  vi.stubGlobal("document", { documentElement: { dataset } })
  vi.stubGlobal("localStorage", { getItem: (key: string) => values.get(key), setItem: (key: string, value: string) => values.set(key, value) })

  const theme = await import("./theme")
  expect(dataset.theme).toBe("light")
  theme.setTheme("dark")
  expect(values.get("vilauncher.theme")).toBe("dark")
})
