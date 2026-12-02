import { FolderOpen, RotateCcw } from "lucide-react"
import { useEffect, useState } from "react"
import { Button } from "@/components/ui/button"
import { Dialog } from "@/components/ui/dialog"
import { Group, Row } from "@/components/ui/group"
import { Spinner } from "@/components/ui/spinner"
import { formatBytes, useT } from "@/i18n"
import { run } from "@/lib/store"
import type { Project, SaveFolderView, SavesOverviewView } from "@/lib/types"

/** The one save every native card plays, and the older saves left in place. */
export function SavesTab({ project }: { project: Project }) {
  const t = useT()
  const [view, setView] = useState<SavesOverviewView | null>(null)
  const [loading, setLoading] = useState(true)
  const [failed, setFailed] = useState(false)
  const [picked, setPicked] = useState<string | null>(null)
  const [confirming, setConfirming] = useState(false)
  const load = async () => {
    const next = await run<SavesOverviewView>({ type: "saves_overview" })
    setLoading(false)
    if (!next) {
      setFailed(true)
      return
    }
    setFailed(false)
    setView(next)
  }
  useEffect(() => {
    void load()
  }, [])
  const save = view?.saves.find((s) => s.slug === picked) ?? null
  const detail = (s: SaveFolderView) =>
    [s.updated ? t("library.saves.updated", { date: s.updated }) : t("library.saves.unknownDate"), formatBytes(s.size)].join(" · ")
  return (
    <div className="max-w-[760px] space-y-8">
      <Group title={t("library.saves.active")} description={t("library.saves.activeHint")}>
        <Row
          label={<span className="font-mono break-all text-secondary" data-selectable>{view?.active ?? "…"}</span>}
          hint={view && !view.active_has_files ? t("library.saves.noSaveYet") : undefined}
        >
          <Button size="sm" variant="ghost" disabled={!view} onClick={() => void run({ type: "open", what: "native_saves" })}>
            <FolderOpen /> {t("library.saves.open")}
          </Button>
        </Row>
      </Group>

      <Group title={t("library.saves.older")} description={t("library.saves.olderHint")}>
        {loading ? (
          <p className="flex items-center gap-2 px-4 py-3 text-secondary text-fg-3">
            <Spinner /> {t("library.saves.looking")}
          </p>
        ) : failed ? (
          <p className="px-4 py-3 text-secondary text-bad">{t("library.saves.failed")}</p>
        ) : !view || view.saves.length === 0 ? (
          <p className="px-4 py-3 text-secondary text-fg-3">{t("library.saves.empty")}</p>
        ) : (
          view.saves.map((s) => (
            <Row
              key={s.slug}
              label={
                <label className="flex cursor-pointer items-center gap-3">
                  <input
                    type="radio"
                    name="old-save"
                    checked={picked === s.slug}
                    onChange={() => setPicked(s.slug)}
                    aria-label={t("library.saves.select")}
                  />
                  <span className="min-w-0">
                    <span className="block truncate text-body text-fg">{s.name}</span>
                    <span className="mt-0.5 block text-secondary text-fg-3">{detail(s)}</span>
                    <span className="block truncate font-mono text-caption text-fg-3" data-selectable>{s.path}</span>
                  </span>
                </label>
              }
            >
              <Button
                size="sm"
                variant="ghost"
                onClick={() => void run({ type: "open", what: "save", repo: s.slug })}
                aria-label={t("library.saves.open")}
              >
                <FolderOpen /> {t("library.saves.open")}
              </Button>
            </Row>
          ))
        )}
      </Group>

      <Button variant="primary" disabled={!save} onClick={() => setConfirming(true)}>
        <RotateCcw /> {t("library.saves.restore")}
      </Button>

      <Dialog
        open={confirming}
        onOpenChange={setConfirming}
        eyebrow={project.name}
        title={t("library.saves.confirmTitle", { name: save?.name ?? "" })}
        description={t("library.saves.confirmBody")}
        footer={
          <>
            <Button
              variant="primary"
              disabled={!save}
              onClick={async () => {
                if (!save) return
                const done = await run({ type: "restore_save", slug: save.slug }, t("library.saves.restored"))
                if (done === undefined) return
                setConfirming(false)
                setPicked(null)
                void load()
              }}
            >
              {t("library.saves.confirm")}
            </Button>
            <Button variant="ghost" onClick={() => setConfirming(false)}>
              {t("common.cancel")}
            </Button>
          </>
        }
      >
        {save && <p className="break-all font-mono text-secondary text-fg-3" data-selectable>{save.path}</p>}
      </Dialog>
    </div>
  )
}
