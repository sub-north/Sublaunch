import { useEffect, useId, useState } from "react"
import { Check, Upload, X } from "lucide-react"
import { Button } from "@/components/ui/button"
import { useT } from "@/i18n"
import { noteBuild, openUrl, previewBuild, projectHistory, publicHistory, publishBuild, removePublishedChange } from "@/lib/api"
import { useStore } from "@/lib/store"
import type { BuildHistory, BuildPlaytest, Project, PublicFeed } from "@/lib/types"

export function BuildHistoryFeed({ project, busy }: { project: Project; busy: boolean }) {
  const t = useT()
  const heading = useId()
  const link = useStore((state) => state.snap?.settings.github_workbench)
  const [remote, setRemote] = useState<{ repo: string; feed?: PublicFeed; error?: string }>()
  const [reload, setReload] = useState(0)
  const [apply, setApply] = useState<{ repo: string; destination: string; branch: string; commit: string; buildId?: number; head?: string; preview?: string }>()
  const [localReload, setLocalReload] = useState(0)
  const [doing, setDoing] = useState(false)
  const [actionError, setActionError] = useState("")
  const [result, setResult] = useState<{
    repo: string
    history: BuildHistory | null
  } | null>(null)
  const { repo, built } = project
  const destination = link?.repository ?? ""
  const branch = link?.branch ?? ""
  const isPublic = destination.toLowerCase() === repo.toLowerCase()
  const canPublish = link?.testing === repo
  const isTesting = canPublish || repo.startsWith("local://testing/")
  useEffect(() => {
    if (isPublic) return
    let current = true
    projectHistory(repo).then(
      (history) => { if (current) setResult({ repo, history }) },
      () => { if (current) setResult({ repo, history: null }) },
    )
    return () => { current = false }
  }, [repo, built, busy, isPublic, localReload])
  useEffect(() => {
    if (!isPublic) return
    let current = true
    publicHistory(repo).then(
      (feed) => { if (current) setRemote({ repo, feed }) },
      (problem) => { if (current) setRemote({ repo, error: String(problem) }) },
    )
    return () => { current = false }
  }, [repo, branch, destination, isPublic, reload])

  const feed = remote?.repo === repo ? remote.feed : undefined
  const rows = feed?.rows ?? []
  const pending = apply?.repo === repo ? apply : undefined
  async function reviewPublish(buildId: number, commit: string) {
    setApply({ repo, destination, branch, commit, buildId })
    setActionError("")
    try {
      const preview = await previewBuild(repo, buildId)
      setApply((value) => value?.repo === repo && value.buildId === buildId ? { ...value, preview } : value)
    } catch (error) {
      setActionError(String(error))
    }
  }
  async function applyChange() {
    if (!pending || doing) return
    setDoing(true)
    setActionError("")
    try {
      if (pending.buildId !== undefined) await publishBuild(repo, pending.buildId, pending.destination, pending.branch)
      else if (pending.head) await removePublishedChange(repo, pending.commit, pending.branch, pending.head)
      setApply(undefined)
      setReload((number) => number + 1)
      setLocalReload((number) => number + 1)
    } catch (error) {
      setActionError(String(error))
    } finally {
      setDoing(false)
    }
  }

  const history = result?.repo === repo ? result.history : undefined
  return (
    <section aria-labelledby={heading} className="space-y-3">
      <h2 id={heading} className="font-display text-section font-semibold text-fg">{t(isPublic ? "library.history.publicFeed" : isTesting ? "library.history.testingFeed" : "library.history.title")}</h2>
      {pending && <div className="space-y-2 rounded-lg border border-line bg-fill-2 p-3">
        <p className="text-body">{t(pending.buildId !== undefined ? "library.history.confirmPublish" : "library.history.confirmRemove", { commit: pending.commit.slice(0, 10), repo: pending.destination, branch: pending.branch })}</p>
        {pending.preview && <pre className="max-h-48 overflow-auto whitespace-pre-wrap text-caption text-fg-3" tabIndex={0}>{pending.preview}</pre>}
        {pending.head && rows.findIndex((row) => row.commit === pending.commit) > 0 && (
          <div className="text-caption text-fg-3">
            <p>{t("library.history.laterChanges")}</p>
            <ul className="ml-4 list-disc">{rows.slice(0, rows.findIndex((row) => row.commit === pending.commit)).map((row) => <li key={row.commit}>{row.title}</li>)}</ul>
          </div>
        )}
        {actionError && <p role="alert" className="whitespace-pre-wrap text-caption text-warn">{actionError}</p>}
        <div className="flex gap-2">
          <Button size="sm" disabled={doing || (pending.buildId !== undefined && !pending.preview)} onClick={() => void applyChange()}>{t(pending.buildId !== undefined ? "library.history.publish" : "library.history.removePublic")}</Button>
          <Button size="sm" variant="ghost" disabled={doing} onClick={() => { setApply(undefined); setActionError("") }}>{t("common.cancel")}</Button>
        </div>
      </div>}
      {isPublic && remote?.repo !== repo && <p role="status" className="text-caption text-fg-3">{t("library.history.loading")}</p>}
      {isPublic && remote?.repo === repo && remote.error && <p role="status" className="text-body text-warn">{remote.error}</p>}
      {isPublic && rows.map((entry) => (
        <details key={entry.commit} className="rounded-lg border border-line bg-fill-1 px-4 py-3">
          <summary className="cursor-pointer text-body text-fg">
            <span className="ml-2 font-mono text-caption text-fg-3">{entry.commit.slice(0, 10)}</span>
            <span className={`ml-3 font-medium ${entry.reverted_by ? "line-through" : ""}`}>{entry.title}</span>
            {entry.reverted_by && <span className="ml-3 inline-flex items-center gap-1 text-caption text-fg-3"><X aria-hidden className="size-3" />{t("library.history.removed")}</span>}
            {!entry.reverted_by && entry.source && <span className="ml-3 inline-flex items-center gap-1 text-caption text-fg-3"><Check aria-hidden className="size-3" />{t("library.history.public")}</span>}
          </summary>
          <div className="mt-2 flex flex-wrap gap-2">
            <Button size="sm" variant="ghost" onClick={() => void openUrl(`https://github.com/${destination}/commit/${entry.commit}`)}>{t("library.history.openCommit")}</Button>
            {entry.reverted_by && <Button size="sm" variant="ghost" onClick={() => void openUrl(`https://github.com/${destination}/commit/${entry.reverted_by}`)}>{t("library.history.openReversal")}</Button>}
            {!entry.reverted_by && entry.source && <Button size="sm" variant="ghost" disabled={doing} onClick={() => { setActionError(""); setApply({ repo, destination, branch, commit: entry.commit, head: feed?.head }) }}><X />{t("library.history.removePublic")}</Button>}
          </div>
        </details>
      ))}
      {!isPublic && history === undefined && <p role="status" className="text-caption text-fg-3">{t("library.history.loading")}</p>}
      {history === null && <p role="status" className="text-body text-warn">{t("library.history.unavailable")}</p>}
      {history && history.builds.length === 0 && history.unmatched_runs.length === 0 && (
        <p className="text-body text-fg-3">{t("library.history.empty")}</p>
      )}
      {history && history.unmatched_runs.toReversed().map((run, index) => (
        <details key={`${run.identity.started_at}-${index}`} className="rounded-lg border border-warn/30 bg-warn/8 px-4 py-3">
          <summary className="cursor-pointer text-body font-medium text-warn">
            {t(run.identity.expected_build_id === null ? "library.history.unverified" : "library.history.mismatch")}
          </summary>
          <RunDetails run={run} />
        </details>
      ))}
      {history && history.builds.toReversed().map((build) => (
        <details key={build.id} className="rounded-lg border border-line bg-fill-1 px-4 py-3">
          <summary className="cursor-pointer text-body text-fg">
            <span className="ml-2 font-mono text-caption text-fg-3">{build.source.slice(0, 10)}</span>
            <span className="ml-3 font-medium">{build.summary || t("library.history.build", { number: build.id })}</span>
            <span className="ml-3 text-caption text-fg-3">
              {build.failure ? t("library.history.buildFailed") : build.runs.length ? t(`library.history.${build.runs.at(-1)!.outcome}`) : t("library.history.pending")}
            </span>
          </summary>
          <div className="mt-2 space-y-2 break-all text-caption text-fg-3">
            <p>{new Date(build.built_at).toLocaleString()}</p>
            {build.executable && <>
              <p><code>{build.executable.path}</code></p>
              <p><code>{build.executable.sha256}</code></p>
            </>}
            {build.failure && <p className="whitespace-pre-line text-warn">{build.failure}</p>}
            {build.note && <p className="break-words text-fg-2">{build.note}</p>}
            <BuildNote key={`${repo}-${build.id}`} repo={repo} id={build.id} value={build.note ?? ""} onSaved={() => setLocalReload((number) => number + 1)} />
            {build.runs.toReversed().map((run, index) => <RunDetails key={`${run.identity.started_at}-${index}`} run={run} />)}
            {canPublish && build.executable && /^[a-f0-9]{40}$/i.test(build.source) && (
              build.publication?.repository === destination && build.publication.branch === branch && !build.publication.reverted_by
                ? <p className="flex items-center gap-1"><Check aria-hidden className="size-3" />{t("library.history.public")}</p>
                : <Button size="sm" variant="ghost" disabled={doing} onClick={() => void reviewPublish(build.id, build.source)}><Upload />{t("library.history.publish")}</Button>
            )}
          </div>
        </details>
      ))}
    </section>
  )
}

function BuildNote({ repo, id, value, onSaved }: { repo: string; id: number; value: string; onSaved(): void }) {
  const t = useT()
  const [draft, setDraft] = useState<string>()
  const [error, setError] = useState("")
  const [saving, setSaving] = useState(false)
  if (draft === undefined) return <Button size="sm" variant="ghost" onClick={() => setDraft(value)}>{t("library.history.note")}</Button>
  return <form className="flex flex-wrap items-center gap-2" onSubmit={async (event) => {
    event.preventDefault()
    setSaving(true)
    setError("")
    try {
      await noteBuild(repo, id, draft)
      setDraft(undefined)
      onSaved()
    } catch (problem) {
      setError(String(problem))
    } finally {
      setSaving(false)
    }
  }}>
    <input value={draft} maxLength={280} onChange={(event) => setDraft(event.target.value)} aria-label={t("library.history.note")} className="min-w-48 flex-1 rounded border border-line bg-fill-1 px-2 py-1 text-body" />
    <Button type="submit" size="sm" disabled={saving}>{t("shell.list.saveCategory")}</Button>
    {error && <span role="alert" className="text-warn">{error}</span>}
  </form>
}

function RunDetails({ run }: { run: BuildPlaytest }) {
  const t = useT()
  const settings = run.identity.settings
  const save = settings?.save
  return (
    <div className="mt-2 space-y-1 border-t border-line pt-2 text-caption text-fg-3">
      <p>
        {new Date(run.identity.started_at).toLocaleString()} · {t(`library.history.${run.outcome}`)} · {t("library.history.seconds", { seconds: Math.round(run.elapsed_ms / 1000) })}
        {run.average_fps !== null && ` · ${run.average_fps.toFixed(1)} FPS`}
        {run.average_frame_ms != null && ` · ${t("library.history.frameTime", { ms: run.average_frame_ms.toFixed(1) })}`}
      </p>
      {run.identity.build_id === null && (
        <p className="break-all"><code>{run.identity.executable.path}</code> · <code>{run.identity.executable.sha256}</code></p>
      )}
      {run.identity.settings?.graphics && <p>
        {t("library.history.series", { model: run.identity.settings.graphics.series_s ? "S" : "X" })} · {run.identity.settings.graphics.output} · {Math.round(run.identity.settings.graphics.render_scale * 100)}%
      </p>}
      {!!run.identity.settings?.graphics_cards?.length && <p>{run.identity.settings.graphics_cards.join(", ")}</p>}
      {run.identity.settings?.system_ram_gb != null && <p>{t("library.history.systemRam", { gb: run.identity.settings.system_ram_gb })}</p>}
      {save && <p>
        {t(save === "continue" ? "common.continue" : `dialogs.saves.${save}`)}
        {settings.checkpoint && ` · ${settings.checkpoint}`}
      </p>}
    </div>
  )
}
