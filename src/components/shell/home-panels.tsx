import { useEffect, useState } from "react"
import { Check, Download, FolderOpen, Plus } from "lucide-react"
import { toast } from "sonner"
import { useT } from "@/i18n"
import { act, pickFile, pickFolder, projectHistory } from "@/lib/api"
import { allProjects, run, useAlias, useSelected, useStore } from "@/lib/store"
import type { BuildHistory, Project } from "@/lib/types"
import { LanguageSelect } from "@/features/shared/language-select"

function Reserved({ label }: { label: string }) {
  const t = useT()
  return <div className="home-reserved"><span>{label}</span><small>{t("shell.nav.planned")}</small></div>
}

function History({ project }: { project: Project }) {
  const t = useT()
  const [history, setHistory] = useState<BuildHistory>()
  const [error, setError] = useState("")
  useEffect(() => {
    let active = true
    projectHistory(project.repo).then((value) => { if (active) setHistory(value) })
      .catch((reason) => { if (active) setError(String(reason)) })
    return () => { active = false }
  }, [project.repo])
  return <div className="home-history">
    {error || (!history && t("common.loading"))}
    {history && !history.builds.length && t("library.history.empty")}
    {history?.builds.slice().reverse().map((build) => <div key={build.id}>
      <b>{t("library.history.build", { number: build.id })}</b>
      <span>{build.summary || build.source.slice(0, 7)}</span>
    </div>)}
  </div>
}

export function HomeLibrary({ onSelect, onImport }: { onSelect(): void; onImport(): void }) {
  const t = useT()
  const snap = useStore((s) => s.snap)!
  const alias = useAlias()
  const selected = useSelected()
  const [query, setQuery] = useState("")
  const [showHistory, setShowHistory] = useState(false)
  const [selecting, setSelecting] = useState(false)
  const projects = [...new Map(allProjects(snap).map((p) => [p.repo, p])).values()]
  const visible = projects.filter((p) => alias(p).name.toLowerCase().includes(query.trim().toLowerCase()))
  const choose = async (repo: string) => {
    setSelecting(true)
    try {
      await act({ type: "select", repo })
      await useStore.getState().refresh()
      onSelect()
    } catch (e) { toast.error(String(e)) }
    finally { setSelecting(false) }
  }
  return <>
    {projects.length > 0 && <input type="search" className="home-field" aria-label={t("shell.search")} placeholder={t("shell.search")} value={query} onChange={(e) => setQuery(e.target.value)} />}
    <div className="home-builds">
      {!visible.length && <p>{query ? t("shell.list.noMatch", { query }) : t("library.empty.title")}</p>}
      {visible.map((p) => <button key={p.repo} disabled={selecting} onClick={() => void choose(p.repo)}>
        <span>{alias(p).name}</span>
        {p.installed_build_id != null && <small>{t("library.history.build", { number: p.installed_build_id })}</small>}
        {selected?.repo === p.repo && <Check size={15} />}
      </button>)}
    </div>
    <div className="home-tools">
      <button onClick={onImport}><Download size={15} />{t("common.import")}</button>
      {selected && <button aria-expanded={showHistory} onClick={() => setShowHistory(!showHistory)}>{t("library.history.title")}</button>}
      {selected?.installed && !selected.standalone && selected.kind !== "local" &&
        <button disabled={snap.job.running || snap.active_builds > 0 || !snap.files.ok}
          onClick={() => void run({ type: "warm", repo: selected.repo })}>{t("library.menu.warm")}</button>}
    </div>
    {selected && showHistory && <History key={selected.repo} project={selected} />}
    {snap.job.running && <p role="status">{snap.job.stage}</p>}
    {selected && <details><summary>{t("library.tabs.label")}</summary>
      <Reserved label={t("library.tabs.graphics")} /><Reserved label={t("library.tabs.launch")} />
      <Reserved label={t("library.tabs.saves")} /><Reserved label={t("library.tabs.activity")} />
      <Reserved label={t("library.tabs.notes")} /><Reserved label={t("shell.list.cardActions", { name: alias(selected).name })} />
    </details>}
  </>
}

export function HomeSettings() {
  const t = useT()
  const settings = useStore((s) => s.snap!.settings)
  const screenshot = useStore((s) => s.screenshot)
  return <>
    <label className="home-setting">{t("settings.language.label")}<LanguageSelect /></label>
    <label className="home-setting">{t("settings.privacy.screenshot")}<input type="checkbox" checked={screenshot} onChange={(e) => useStore.getState().setScreenshot(e.target.checked)} /></label>
    {!screenshot && <>
      <div className="home-setting"><div>{t("settings.gameFiles.label")}<small>{settings.game_dir}</small></div>
        <button onClick={async () => { const path = await pickFolder(t("settings.gameFiles.pickTitle")); if (path) await run({ type: "set_game_dir", path }) }}><FolderOpen size={16} />{t("common.choose")}</button>
      </div>
      <div className="home-setting">
        <div>{t("shell.nav.bcpack")}<small>{settings.bcpack_path || t("shell.nav.noFile")}</small></div>
        <div className="home-tools">
          <button onClick={async () => {
            try {
              const path = await pickFile(t("shell.nav.bcpack"), [{ name: "BCPack", extensions: ["bin"] }])
              if (path) await run({ type: "set_bcpack_path", path })
            } catch (error) { toast.error(String(error)) }
          }}><FolderOpen size={16} />{t("common.choose")}</button>
          {settings.bcpack_path && <button onClick={() => void run({ type: "set_bcpack_path", path: null })}>{t("settings.fsr.clear")}</button>}
        </div>
      </div>
      <label className="home-setting">{t("settings.shaders.warm")}<input type="checkbox" checked={settings.warm_before_play} onChange={(e) => void run({ type: "set_settings", patch: { warm_before_play: e.target.checked } })} /></label>
      <label className="home-setting">{t("settings.shaders.pipelines")}<input type="checkbox" checked={settings.warm_pipelines} onChange={(e) => void run({ type: "set_settings", patch: { warm_pipelines: e.target.checked } })} /></label>
      <details><summary>{t("shell.nav.moreSettings")}</summary>
        <Reserved label={t("settings.storage.title")} /><Reserved label={t("settings.tools.title")} />
        <Reserved label={t("settings.updates.title")} /><Reserved label={t("settings.gitProviders.title")} />
        <Reserved label={t("settings.appearance.title")} /><Reserved label={t("settings.graphics.title")} />
        <Reserved label={t("settings.upscaling.title")} /><Reserved label={t("settings.agents.title")} />
        <Reserved label={t("settings.controllerKeys.title")} />
      </details>
    </>}
  </>
}

export function ProfileEditor({ project, onSave }: { project: Project; onSave(): void }) {
  const t = useT()
  const [name, setName] = useState("")
  return <form className="home-tools" onSubmit={async (event) => {
    event.preventDefault()
    if (name.trim() && await run({ type: "save_preset", repo: project.repo, name: name.trim(), include_switches: !project.standalone })) onSave()
  }}>
    <input className="home-field" aria-label={t("library.presets.name")} placeholder={t("library.presets.name")} value={name} onChange={(e) => setName(e.target.value)} />
    <button disabled={!name.trim()}><Plus size={15} />{t("library.presets.saveAs")}</button>
  </form>
}
