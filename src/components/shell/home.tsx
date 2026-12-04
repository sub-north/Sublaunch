import { ArrowLeft, Check, ChevronDown, Download, Layers, Play, Settings2, UserRound } from "lucide-react"
import { LibraryView } from "@/features/library/library-view"
import { SettingsView } from "@/features/settings/settings-view"
import { Sidebar } from "./sidebar"
import { ProfileEditor } from "./home-panels"
import { HomeImport } from "@/features/dialogs/dialogs"
import { Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger } from "@/components/ui/menu"
import { PrimaryAction } from "@/features/library/primary-action"
import { useT } from "@/i18n"
import { run, useAlias, useSelected, useStore } from "@/lib/store"
import "./home.css"

function PlayStatus({ repo }: { repo: string }) {
  const t = useT()
  const job = useStore((state) => state.snap?.job)
  if (!job || job.repo !== repo) return null
  if (!job.running) return job.failed ? <p className="home-warm" role="alert">{job.stage}</p> : null
  if (job.stage_kind === "playing") return <p className="home-warm" role="status">
    {job.game_pid ? `${job.stage} · PID ${job.game_pid}` : job.stage}
    {job.can_force_stop && <button onClick={() => void run({ type: "force_stop" })}>{t("shell.nav.forceStop")}</button>}
    {job.warm_failed && <span>{t("shell.nav.warmFailed")}</span>}
  </p>
  if (job.stage_kind === "cataloguing") return <div className="home-warm">
    <span role="status">{t("shell.nav.cataloguing")}</span>
    <progress aria-label={t("shell.nav.cataloguing")} value={job.warm_counts?.[0]} max={job.warm_counts?.[1] ?? 1} />
    {job.stoppable && <button onClick={() => void run({ type: "stop" })}>{t("common.stop")}</button>}
  </div>
  if (job.stage_kind !== "warming") return null
  const counts = job.warm_counts
  const label = counts ? counts[1] === 0 ? t("shell.nav.nothingQueued")
    : t("shell.nav.pipelineCount", { done: counts[0], total: counts[1] }) : job.stage
  return <div className="home-warm">
    <span role="status">{label}</span>
    {counts?.[1] !== 0 && <progress aria-label={label} value={counts?.[0]} max={counts?.[1] ?? 1} />}
    {job.stoppable && <button onClick={() => void run({ type: "stop" })}>{t("common.stop")}</button>}
  </div>
}

export function Home() {
  const t = useT()
  const project = useSelected()
  const alias = useAlias()
  const ready = useStore((s) => !!s.snap)
  const panel = useStore((s) => s.view)
  const setPanel = useStore((s) => s.setView)
  const close = () => setPanel("home")
  const presets = useStore((s) => s.snap?.presets)
  const compatible = presets?.filter((preset) => !project?.standalone || preset.switches == null) ?? []

  return (
    <section className="launcher-home" aria-label={t("shell.nav.home")}>
      <div className="home-terminal" aria-hidden="true" />
      <Menu modal={false}>
        <MenuTrigger asChild>
          <button className="home-profiles" disabled={!ready}>
            <UserRound size={17} />
            <span>{t("shell.nav.profiles")}</span>
            <ChevronDown size={15} />
          </button>
        </MenuTrigger>
        <MenuContent align="center" className="home-profile-menu" aria-label={t("shell.nav.profiles")}>
          <p className="home-profile-context">{project ? alias(project).name : t("shell.nav.noBuild")}</p>
          {project && compatible.map((preset) => (
            <MenuItem key={preset.name} onSelect={() => void run({ type: "apply_preset", repo: project.repo, name: preset.name })}>
              <span className="min-w-0 flex-1 truncate">{preset.name}</span>
              {project.launch.selected_preset === preset.name && <Check />}
            </MenuItem>
          ))}
          {project && compatible.length > 0 && <MenuSeparator />}
          <MenuItem onSelect={() => {
            setPanel(project ? "profiles" : "library")
          }}>
            {project ? <Settings2 /> : <Layers />}
            {t(project ? "shell.nav.managePresets" : "shell.nav.chooseBuild")}
          </MenuItem>
        </MenuContent>
      </Menu>
      <div className={`home-panel home-panel--${panel}`}>
        {panel !== "home" && ready ? <section className="home-sheet" key={panel}>
          <header><button className="home-back" onClick={close} aria-label={t("shell.nav.home")}><ArrowLeft size={18} /></button>
            <h1>{t(panel === "import" ? "common.import" : `shell.nav.${panel}`)}</h1></header>
          {panel === "library" && <div className="library-workspace"><Sidebar /><LibraryView /></div>}
          {panel === "settings" && <SettingsView />}
          {panel === "profiles" && project && <ProfileEditor project={project} onSave={close} />}
          {panel === "import" && <HomeImport onClose={() => setPanel("library")} />}
        </section> : <>
        {project && <p className="home-current">{alias(project).name}
          {project.installed_build_id != null && <> · {t("library.history.build", { number: project.installed_build_id })}</>}
        </p>}
        <div className="home-grid">
          <div className="home-primary">
            {project ? <PrimaryAction project={project} /> : (
              <button disabled={!ready} onClick={() => setPanel("library")}>
                <Play fill="currentColor" /> {t("library.action.play")}
              </button>
            )}
          </div>
          <button className="home-library" disabled={!ready} onClick={() => setPanel("library")}>
            <Layers /> {t("shell.nav.library")}
          </button>
          <button className="home-secondary" disabled={!ready} onClick={() => setPanel("import")}>
            <Download /> {t("common.import")}
          </button>
          <button className="home-secondary" disabled={!ready} onClick={() => setPanel("settings")}>
            <Settings2 /> {t("shell.nav.settings")}
          </button>
        </div>
        {project && <PlayStatus repo={project.repo} />}
        </>}
      </div>
    </section>
  )
}
