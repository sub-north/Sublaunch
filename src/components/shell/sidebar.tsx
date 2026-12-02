import { BadgeCheck, LayoutGrid, MoreHorizontal, Plus, Search, Settings2 } from "lucide-react"
import { motion } from "motion/react"
import { memo, useCallback, useEffect, useId, useMemo, useRef, useState } from "react"
import { toast } from "sonner"
import { ProjectAvatar } from "@/components/art/project-avatar"
import { Button } from "@/components/ui/button"
import { Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger } from "@/components/ui/menu"
import { Spinner } from "@/components/ui/spinner"
import { Tooltip } from "@/components/ui/tooltip"
import { useT } from "@/i18n"
import { assess, sortProjects, withSpec } from "@/lib/compat"
import { openUrl, platformName, startTesting } from "@/lib/api"
import { builtCommit, fps, gpuText, repoGroup, shortStage } from "@/lib/format"
import { type JobState, run, scheduleRefresh, useAlias, useJob, useStore } from "@/lib/store"
import { useShallow } from "zustand/react/shallow"
import type { GitHubWorkbench, Project, SystemInfo } from "@/lib/types"
import { cn } from "@/lib/utils"
import { Brand } from "./brand"
import { LauncherUpdate } from "@/features/shared/launcher-update"
import { JobCard } from "./job-card"
import { SidebarSkeleton } from "./skeleton"

const ROW = "[data-row]"
const CATEGORY_KEY = "sublaunch.sidebar.categories"
const CARD = "application/x-sublaunch-card"
const CATEGORY = "application/x-sublaunch-category"

type Category = { id: string; label?: string }
type CategoryLayout = { categories: Category[]; placements: Record<string, string>; order?: Record<string, string[]> }
type SidebarEdit = { kind: "category" | "copy"; id?: string; repo?: string; name: string; category: string }

function fixedRole(project: Project, link?: GitHubWorkbench | null, copies?: Record<string, string>) {
  if (project.repo === link?.testing || project.repo.startsWith("local://testing/")) return "testing"
  const repo = project.repo.toLowerCase()
  if (repo === link?.repository.toLowerCase() || copies?.[repo]) return "public"
  if (project.kind === "git" && /^[a-z0-9-]+\/[a-z0-9_.-]+$/i.test(repo) && repoGroup(project.current_branch) === "public") return "public"
}

function initialCategories(): CategoryLayout {
  try {
    const raw = localStorage.getItem(CATEGORY_KEY)
    const saved = raw ? JSON.parse(raw) : null
    if (Array.isArray(saved?.categories) && saved.placements && typeof saved.placements === "object") {
      const missing = ["public", "testing"].filter((id) => !saved.categories.some((category: Category) => category.id === id))
      return { ...saved, categories: [...missing.map((id) => ({ id })), ...saved.categories] }
    }
  } catch { /* The sidebar can still open with its defaults. */ }
  return { categories: [{ id: "public" }, { id: "testing" }, { id: "custom" }], placements: {} }
}

export function Sidebar() {
  const t = useT()
  // The parts the list shows, each kept as the same object while it does not change: no new drawing per snapshot.
  const snap = useStore(
    useShallow((s) =>
      s.snap
        ? { list: s.snap.list, custom: s.snap.custom, settings: s.snap.settings, system: s.snap.system, selected: s.snap.selected, site: s.snap.brand.site }
        : null,
    ),
  )
  const job = useJob()
  // macOS draws its traffic lights over the sidebar's top left (tauri.macos.conf.json): they get the top strip, the brand sits below.
  const mac = (useStore((s) => s.snap?.brand.platform) ?? platformName()) === "macos"
  const view = useStore((s) => s.view)
  const setView = useStore((s) => s.setView)
  const search = useStore((s) => s.search)
  const setSearch = useStore((s) => s.setSearch)
  const open = useStore((s) => s.open)
  const screenshot = useStore((s) => s.screenshot)
  const listRef = useRef<HTMLDivElement>(null)
  const searchRef = useRef<HTMLInputElement>(null)
  // The row that takes Tab into the list (roving tabindex): the last one focused, else the selection.
  const [cursor, setCursor] = useState<string | null>(null)
  const [layout, setLayout] = useState(initialCategories)
  const [edit, setEdit] = useState<SidebarEdit | null>(null)
  const [copying, setCopying] = useState(false)
  const [starting, setStarting] = useState(false)
  useEffect(() => { localStorage.setItem(CATEGORY_KEY, JSON.stringify(layout)) }, [layout])

  const query = screenshot ? "" : search.trim().toLowerCase()
  const loading = !snap || snap.list.status === "loading"
  const workbench = snap?.settings.github_workbench
  const testingCopies = snap?.settings.testing_copies
  const projects = useMemo(() => sortProjects((snap?.custom ?? []).filter((p) => !query || p.name.toLowerCase().includes(query) || p.repo.toLowerCase().includes(query)), snap?.settings.list_sort ?? 0), [snap?.custom, snap?.settings.list_sort, query])
  const groups = useMemo(() => {
    const sections = layout.categories.map((category) => ({ ...category, rows: [] as Project[] }))
    const other = { id: "uncategorized", rows: [] as Project[] }
    for (const p of projects) {
      const role = fixedRole(p, workbench, testingCopies)
      const fallback = p.kind === "git" ? repoGroup(p.current_branch) : "custom"
      const section = sections.find((item) => item.id === (role ?? layout.placements[p.repo] ?? fallback)) ?? other
      section.rows.push(p)
    }
    const groups = other.rows.length ? [...sections, other] : sections
    for (const group of groups) {
      const order = layout.order?.[group.id] ?? []
      if (order.length) {
        const positions = new Map(order.map((repo, index) => [repo, index]))
        group.rows.sort((a, b) => (positions.get(a.repo) ?? order.length) - (positions.get(b.repo) ?? order.length))
      }
    }
    return groups
  }, [layout, projects, workbench, testingCopies])
  const categoryLabel = ({ id, label }: Category) => label ?? t(`shell.list.sections.${id as "public" | "testing" | "custom" | "uncategorized"}`)
  const moveCard = (repo: string, category: string, before?: string) => setLayout((value) => {
    if (before === repo) return value
    const project = projects.find((item) => item.repo === repo)
    const role = project && fixedRole(project, workbench, testingCopies)
    if (role && role !== category) return value
    const displayed = groups.find((group) => group.id === category)?.rows.map((row) => row.repo) ?? []
    const order = [...new Set([...(value.order?.[category] ?? []), ...displayed])].filter((id) => id !== repo)
    const target = before ? order.indexOf(before) : -1
    order.splice(target < 0 ? order.length : target, 0, repo)
    return { ...value, placements: { ...value.placements, [repo]: category }, order: { ...value.order, [category]: order } }
  })
  async function createTesting(repo: string) {
    setStarting(true)
    try {
      await startTesting(repo)
      scheduleRefresh()
    } catch (error) {
      toast.error(String(error))
    } finally {
      setStarting(false)
    }
  }
  const moveGroup = (from: string, to: string) => setLayout((value) => {
    const source = value.categories.findIndex(({ id }) => id === from)
    const target = value.categories.findIndex(({ id }) => id === to)
    if (source < 0 || target < 0 || source === target) return value
    const categories = [...value.categories]
    const [category] = categories.splice(source, 1)
    categories.splice(target, 0, category!)
    return { ...value, categories }
  })
  const saveEdit = async (event: React.FormEvent) => {
    event.preventDefault()
    const name = edit?.name.trim()
    if (!edit || !name || copying) return
    if (edit.kind === "copy" && edit.repo) {
      setCopying(true)
      const repo = await run<string>({ type: "copy_build", repo: edit.repo, name })
      setCopying(false)
      if (!repo) return
      moveCard(repo, edit.category)
    } else {
      const id = edit.id ?? `category-${crypto.randomUUID()}`
      setLayout((value) => ({ ...value, categories: edit.id
        ? value.categories.map((item) => item.id === id ? { id, label: name } : item)
        : [...value.categories, { id, label: name }] }))
    }
    setEdit(null)
  }
  const order = groups.flatMap((section) => section.rows.map((p) => p.repo))
  const active = cursor && order.includes(cursor) ? cursor : snap?.selected && order.includes(snap.selected) ? snap.selected : order[0]
  // Worked out once for the whole list; unchanged parts of a snapshot keep their objects, so this holds between snapshots.
  const system = useMemo(() => (snap ? withSpec(snap.system, snap.settings) : null), [snap?.system, snap?.settings])
  const onRowFocus = useCallback((repo: string) => setCursor(repo), [])

  const rows = () => [...(listRef.current?.querySelectorAll<HTMLElement>(ROW) ?? [])]
  const onListKey = (e: React.KeyboardEvent) => {
    const all = rows()
    const i = all.indexOf(document.activeElement as HTMLElement)
    if (i < 0) return
    let next: number
    if (e.key === "ArrowDown") next = Math.min(i + 1, all.length - 1)
    else if (e.key === "ArrowUp") {
      if (i === 0) {
        e.preventDefault()
        searchRef.current?.focus()
        return
      }
      next = i - 1
    } else if (e.key === "Home") next = 0
    else if (e.key === "End") next = all.length - 1
    else return
    e.preventDefault()
    all[next]?.focus()
  }
  const onSearchKey = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "ArrowDown") {
      const target = listRef.current?.querySelector<HTMLElement>(`${ROW}[tabindex="0"]`) ?? rows()[0]
      if (target) {
        e.preventDefault()
        target.focus()
      }
    } else if (e.key === "Escape" && search) {
      e.preventDefault()
      e.stopPropagation()
      setSearch("")
    }
  }

  return (
    <aside className="flex w-[264px] shrink-0 flex-col border-r border-line bg-sidebar">
      <div data-tauri-drag-region="deep" className={cn("drag flex shrink-0 items-center px-4", mac ? "h-[78px] items-end pb-3" : "h-12")}>
        <Brand />
      </div>
      <nav className="space-y-1 px-2 pt-1" aria-label={t("shell.nav.label")}>
        <NavItem icon={<LayoutGrid />} label={t("shell.nav.library")} active={view === "library"} onClick={() => setView("library")} />
        <NavItem icon={<Settings2 />} label={t("shell.nav.settings")} active={view === "settings"} onClick={() => setView("settings")} />
      </nav>
      <div className="flex items-center gap-1.5 px-2 pt-4">
        <label className="relative block min-w-0 flex-1">
          <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-fg-3" />
          <input
            ref={searchRef}
            value={screenshot ? "" : search}
            onChange={(e) => setSearch(e.target.value)}
            onKeyDown={onSearchKey}
            placeholder={t("shell.search")}
            aria-label={t("shell.search")}
            aria-controls="sidebar-projects"
            spellCheck={false}
            className="h-8 w-full rounded-md border border-line bg-fill-1 pr-3 pl-9 text-secondary text-fg placeholder:text-fg-3 transition-colors hover:border-line-2 focus-visible:border-accent/60 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent/25"
          />
        </label>
      </div>
      {!screenshot && <div className="flex items-center justify-between px-3 pt-2">
        <span className="text-caption font-semibold text-fg-2">{t("shell.list.categories")}</span>
        <Button size="icon-sm" variant="ghost" aria-label={t("shell.list.addCategory")} onClick={() => setEdit({ kind: "category", name: "", category: "" })}><Plus /></Button>
      </div>}
      {edit && <form className="space-y-2 px-3 pb-2" onSubmit={saveEdit}>
        <label className="block text-caption text-fg-2">
          {t(edit.kind === "copy" ? "shell.list.copyBuild" : "shell.list.categoryName")}
          <input className="block w-full rounded border border-line bg-fill-1 px-2 py-1 text-body" value={edit.name} maxLength={120} onChange={(event) => setEdit({ ...edit, name: event.target.value })} />
        </label>
        {edit.kind === "copy" && <select className="w-full rounded border border-line bg-fill-1 px-2 py-1 text-body" aria-label={t("shell.list.destination")} value={edit.category} onChange={(event) => setEdit({ ...edit, category: event.target.value })}>
          {layout.categories.map((category) => <option key={category.id} value={category.id}>{categoryLabel(category)}</option>)}
          <option value="uncategorized">{t("shell.list.sections.uncategorized")}</option>
        </select>}
        <div className="flex gap-2">
          <Button type="submit" size="sm" disabled={!edit.name.trim() || copying}>{t("shell.list.saveCategory")}</Button>
          <Button type="button" variant="ghost" size="sm" disabled={copying} onClick={() => setEdit(null)}>{t("common.cancel")}</Button>
        </div>
      </form>}
      <div
        ref={listRef}
        id="sidebar-projects"
        aria-label={t("shell.list.label")}
        aria-busy={loading || undefined}
        onKeyDown={onListKey}
        className="min-h-0 flex-1 overflow-y-auto px-2 pb-4"
      >
        {loading && <SidebarSkeleton />}
        {groups.length > 0 && snap && groups.map((section) => (
          <Section key={section.id} title={categoryLabel(section)}
            onDragOver={(event) => {
              if (event.dataTransfer.types.includes(CARD) || event.dataTransfer.types.includes(CATEGORY)) event.preventDefault()
            }}
            onDrop={(event) => {
              event.preventDefault()
              const card = event.dataTransfer.getData(CARD)
              const category = event.dataTransfer.getData(CATEGORY)
              if (card && projects.some(({ repo }) => repo === card)) moveCard(card, section.id)
              if (category) moveGroup(category, section.id)
            }}
            header={!screenshot && section.id !== "uncategorized" && (
              <Menu>
                <MenuTrigger asChild>
                  <Button size="icon-sm" variant="ghost" aria-label={t("shell.list.categoryActions")} draggable onDragStart={(event) => event.dataTransfer.setData(CATEGORY, section.id)}><MoreHorizontal /></Button>
                </MenuTrigger>
                <MenuContent>
                  <MenuItem onSelect={() => setEdit({ kind: "category", id: section.id, name: categoryLabel(section), category: "" })}>{t("shell.list.renameCategory")}</MenuItem>
                  {layout.categories.findIndex(({ id }) => id === section.id) > 0 && <MenuItem onSelect={() => moveGroup(section.id, layout.categories[layout.categories.findIndex(({ id }) => id === section.id) - 1]!.id)}>{t("shell.list.moveUp")}</MenuItem>}
                  {layout.categories.findIndex(({ id }) => id === section.id) < layout.categories.length - 1 && <MenuItem onSelect={() => moveGroup(section.id, layout.categories[layout.categories.findIndex(({ id }) => id === section.id) + 1]!.id)}>{t("shell.list.moveDown")}</MenuItem>}
                  {section.id !== "public" && section.id !== "testing" && <MenuItem onSelect={() => setLayout((value) => ({ ...value, categories: value.categories.filter(({ id }) => id !== section.id) }))}>{t("shell.list.removeCategory")}</MenuItem>}
                </MenuContent>
              </Menu>
            )}>
            {section.rows.map((p) => {
              const role = fixedRole(p, workbench, testingCopies)
              return (
              <li key={p.repo} className="flex items-center" draggable={!screenshot} onDragStart={(event) => event.dataTransfer.setData(CARD, p.repo)}
                onDragOver={(event) => { if (event.dataTransfer.types.includes(CARD)) event.preventDefault() }}
                onDrop={(event) => {
                  const repo = event.dataTransfer.getData(CARD)
                  if (repo && projects.some((project) => project.repo === repo)) {
                    event.preventDefault()
                    event.stopPropagation()
                    moveCard(repo, section.id, p.repo)
                  }
                }}>
                <div className="min-w-0 flex-1">
                <Row
                  project={p}
                  selected={snap.selected === p.repo}
                  job={p.build_job ?? (job?.repo === p.repo ? job : null)}
                  system={system}
                  site={snap.site}
                  tabbable={p.repo === active}
                  onFocus={onRowFocus}
                />
                </div>
                {!screenshot && <Menu>
                  <MenuTrigger asChild><Button size="icon-sm" variant="ghost" aria-label={t("shell.list.cardActions", { name: p.name })}><MoreHorizontal /></Button></MenuTrigger>
                  <MenuContent>
                    {role === "public" && <MenuItem disabled={starting || !p.installed || !p.runnable}
                      onSelect={() => void createTesting(p.repo)}>{t("shell.list.startTesting")}</MenuItem>}
                    <MenuItem disabled={!p.installed || !p.runnable} onSelect={() => setEdit({ kind: "copy", repo: p.repo, name: p.name, category: role === "public" ? "uncategorized" : section.id })}>{t("shell.list.copyBuild")}</MenuItem>
                    {!role && <MenuSeparator />}
                    {!role && layout.categories.filter(({ id }) => id !== section.id).map((category) => <MenuItem key={category.id} onSelect={() => moveCard(p.repo, category.id)}>{t("shell.list.moveTo", { category: categoryLabel(category) })}</MenuItem>)}
                  </MenuContent>
                </Menu>}
              </li>
              )
            })}
          </Section>
        ))}
        {snap?.list.status === "ready" && order.length === 0 && (
          <div className="px-2 pt-6">
            <p className="text-secondary text-fg-2">{query ? t("shell.list.noMatch", { query: search.trim() }) : t("library.empty.title")}</p>
            {query ? (
              <Button variant="ghost" size="sm" className="mt-2 -ml-3" onClick={() => setSearch("")}>{t("shell.list.clearSearch")}</Button>
            ) : null}
          </div>
        )}
      </div>
      <div className="space-y-2 border-t border-line px-2 py-3">
        <LauncherUpdate />
        <JobCard />
        {!screenshot && (
          <Button variant="ghost" size="sm" className="w-full justify-start gap-3 px-2" onClick={() => open({ kind: "import" })}>
            <Plus className="size-4!" /> {t("shell.list.import")}
          </Button>
        )}
      </div>
    </aside>
  )
}

function Section({ title, header, children, onDragOver, onDrop }: {
  title: string; header?: React.ReactNode; children: React.ReactNode
  onDragOver?: React.DragEventHandler; onDrop?: React.DragEventHandler
}) {
  const id = useId()
  return (
    <section aria-labelledby={id} className="pt-3" onDragOver={onDragOver} onDrop={onDrop}>
      <div className="flex items-center justify-between px-2 pb-1">
        <h2 id={id} className="text-caption font-semibold tracking-[0.01em] text-fg-2">{title}</h2>
        {header}
      </div>
      <ul role="list">{children}</ul>
    </section>
  )
}

function NavItem({ icon, label, active, onClick }: { icon: React.ReactNode; label: string; active: boolean; onClick(): void }) {
  return (
    <button
      type="button"
      onClick={onClick}
      aria-current={active ? "page" : undefined}
      className={cn(
        "flex h-8 w-full cursor-pointer items-center gap-3 rounded-md px-2 text-body font-medium transition-colors duration-150 [&_svg]:size-4",
        active ? "bg-fill-3 text-fg [&_svg]:text-accent-fg" : "text-fg-2 hover:bg-fill-2 hover:text-fg active:bg-fill-3 [&_svg]:text-fg-3",
      )}
    >
      {icon}
      {label}
    </button>
  )
}

type RowProps = {
  project: Project
  selected: boolean
  job: Pick<JobState, "running" | "stage" | "stage_kind"> | null
  /** The PC, with the player's own RAM and video memory (withSpec). */
  system: SystemInfo | null
  site: string
  tabbable: boolean
  onFocus(repo: string): void
}

/** Drawn again only when its own project, job or selection changes (memo), not for every snapshot. */
const Row = memo(function Row({ project: p, selected, job, system, site, tabbable, onFocus }: RowProps) {
  const t = useT()
  const alias = useAlias()(p)
  const setView = useStore((s) => s.setView)
  const working = !!job?.running
  const branch = p.kind === "git" ? p.current_branch : null
  const built = p.build_name ?? builtCommit(p.built)
  let line: React.ReactNode
  let tone = "text-fg-3"
  if (working) {
    line = <><Spinner className="size-3 text-accent-fg" /> {shortStage(job.stage_kind, job.stage)}</>
    tone = "text-accent-fg"
  } else if (p.listing.nuked) {
    line = t(p.installed ? "shell.row.keptCopy" : "shell.row.takenDown")
    tone = "text-warn"
  } else if (p.update) {
    line = t("shell.row.update")
    tone = "text-warn"
  } else if (p.kind === "zip") {
    line = t("shell.row.imported")
  } else if (p.custom) {
    line = p.installed ? t("shell.row.installedByLink") : t("shell.row.byLink")
  } else {
    const f = fps(p)
    // Where a build doesn't fit the PC, its warning takes the place of the cards it runs on.
    const verdict = assess(p, system)
    if (verdict.level === "concern") tone = "text-warn"
    const detail = verdict.warning ?? (p.gpu.length ? gpuText(p.gpu) : null)
    line = [f != null ? `${f} fps` : null, detail].filter(Boolean).join(" · ") || t("shell.row.notMeasured")
  }
  return (
    <button
      type="button"
      data-row
      tabIndex={tabbable ? 0 : -1}
      onFocus={() => onFocus(p.repo)}
      aria-current={selected ? "true" : undefined}
      onClick={() => {
        // A taken-down project has nothing to install: its page on VIPortLive explains it. An installed copy still plays.
        if (p.listing.nuked && !p.installed) {
          void openUrl(p.listing.id ? `${site}/projects/${p.listing.id}` : site)
          return
        }
        setView("library")
        void run({ type: "select", repo: p.repo })
      }}
      className="group relative flex h-[52px] w-full cursor-pointer items-center gap-3 rounded-md px-2 text-left focus-visible:outline-offset-0"
    >
      {selected && (
        <motion.span layoutId="sidebar-pick" className="absolute inset-0 rounded-md bg-fill-3" transition={{ type: "spring", duration: 0.28, bounce: 0.1 }} />
      )}
      <span className="absolute inset-0 rounded-md transition-colors duration-150 group-hover:bg-fill-1 group-active:bg-fill-2" />
      <ProjectAvatar project={p} owner={alias.owner} size={32} className="relative" />
      <span className="relative min-w-0 flex-1">
        <span className="flex items-center gap-1">
          <Name text={alias.name} className={selected ? "text-fg" : "text-fg/90"} />
          {branch && (
            <span className="shrink-0 rounded-xs bg-fill-2 px-1 font-mono text-caption leading-4 text-fg-2" title={t("shell.row.branch")}>
              {branch}
            </span>
          )}
          {p.verified && <BadgeCheck aria-label={t("shell.row.verified")} className="size-3.5 shrink-0 text-fg-3" />}
          {p.activity?.pending && !working && <span className="ml-1 size-1.5 shrink-0 rounded-full bg-fg-2" aria-label={p.activity.pending} />}
        </span>
        <span className={cn("flex min-w-0 items-center gap-1 truncate text-caption", tone)}>
          <span className="truncate">{line}</span>
          {built && <span className="shrink-0 font-mono text-fg-4" title={t("shell.row.built")}>· {built}</span>}
        </span>
      </span>
      {p.personal_fps != null && (
        <span className="relative shrink-0 rounded-md bg-fill-2 px-1.5 py-0.5 text-caption tabular-nums text-fg-2" title={t("library.hero.personalFps")}>
          {p.personal_fps.toFixed(1)} fps
        </span>
      )}
    </button>
  )
})

/** A project name that shows itself whole in a tooltip when the row cuts it short. */
function Name({ text, className }: { text: string; className?: string }) {
  const [el, setEl] = useState<HTMLSpanElement | null>(null)
  const [cut, setCut] = useState(false)
  useEffect(() => {
    if (!el) return
    const check = () => setCut(el.scrollWidth > el.clientWidth + 1)
    check()
    const ro = new ResizeObserver(check)
    ro.observe(el)
    return () => ro.disconnect()
  }, [el, text])
  const name = (
    <span ref={setEl} className={cn("truncate text-body font-medium", className)}>
      {text}
    </span>
  )
  return cut ? <Tooltip label={text} side="right">{name}</Tooltip> : name
}
