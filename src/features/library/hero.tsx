import { BadgeCheck, Copy, ExternalLink, FolderOpen, MoreHorizontal, RefreshCw, RotateCcw, Trash2, Wrench, X } from "lucide-react"
import { Aurora } from "@/components/art/aurora"
import { avatarUrl, ProjectAvatar } from "@/components/art/project-avatar"
import { Button } from "@/components/ui/button"
import { Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger } from "@/components/ui/menu"
import { Tooltip } from "@/components/ui/tooltip"
import { toast } from "sonner"
import { useT } from "@/i18n"
import { copyText, openUrl } from "@/lib/api"
import { fps, gpuText } from "@/lib/format"
import { run, useAlias, useStore } from "@/lib/store"
import type { Project } from "@/lib/types"
import { cn } from "@/lib/utils"
import { ActionNote, PrimaryAction } from "./primary-action"
import { useUpdateWarning } from "./update-button"

/**
 * The summary's first sentence, whole, or nothing: never cut mid-word. Too
 * long for two lines under the title, or no full sentence at all (the
 * tracker's text can be clipped), and it is left to Overview > About.
 */
export function leadSentence(summary: string): string | null {
  const m = summary.trim().match(/^[\s\S]+?[.!?](?=["”’)]?(\s+["“(]?[A-Z0-9]|\s*$))/)
  const s = m?.[0].trim()
  return s && s.length <= 170 ? s : null
}

const NO_PICTURES: string[] = []

export function Hero({ project: p }: { project: Project }) {
  const t = useT()
  const screenshot = useStore((s) => s.screenshot)
  const backgrounds = useStore((s) => s.snap!.backgrounds)
  const alias = useAlias()(p)
  const playing = useStore((s) => s.snap!.job.running && s.snap!.job.stage_kind === "playing")
  const source = p.kind === "zip" ? t("library.hero.imported") : p.custom ? t("library.hero.addedByLink") : "VIPortLive"
  const lead = screenshot ? null : leadSentence(p.summary)
  return (
    <section className="relative isolate shrink-0" style={{ minHeight: "clamp(220px, 32vh, 340px)" }}>
      <Aurora seed={p.repo} still={playing} pictures={screenshot ? NO_PICTURES : backgrounds} art={alias.owner ? avatarUrl(alias.owner, 256) : null} />
      <div className="relative z-10 flex h-full min-h-[inherit] max-w-[1280px] flex-col justify-end px-4 pt-8 pb-5 sm:px-6">
        <div className="flex items-end gap-6">
          <ProjectAvatar project={p} owner={alias.owner} size={88} className="shadow-[0_12px_32px_-8px_rgb(0_0_0/0.6)]" />
          <div className="min-w-0 flex-1">
            <p className="flex items-center gap-2 text-body text-fg-2">
              <span>{source}</span>
              {p.verified && (
                <>
                  <span className="text-fg-4">·</span>
                  <span className="inline-flex items-center gap-1"><BadgeCheck className="size-4" /> {t("library.hero.verified")}</span>
                </>
              )}
            </p>
            <h1 className="mt-1 pb-1 break-words text-balance font-display text-hero font-bold tracking-[-0.035em] text-fg [text-shadow:0_2px_24px_rgb(0_0_0/0.35)]">
              {alias.name}
            </h1>
          </div>
        </div>
        {lead && <p className="mt-4 max-w-[640px] text-lead text-pretty text-fg-2" data-selectable>{lead}</p>}
        <Stats project={p} />
        <div className="mt-6 flex items-center gap-2">
          <PrimaryAction project={p} />
          {p.web_url && !screenshot && (
            <Tooltip label={t("library.hero.openRepo")}>
              <Button variant="secondary" size="icon-lg" aria-label={t("library.hero.openRepo")} onClick={() => openUrl(p.web_url!).catch((error) => toast.error(String(error)))}>
                <ExternalLink />
              </Button>
            </Tooltip>
          )}
          <MoreMenu project={p} />
        </div>
        <div className="mt-3 min-h-5">
          <ActionNote project={p} />
        </div>
      </div>
    </section>
  )
}

/** What the tracker measured, as a line of type: only what is known. */
function Stats({ project: p }: { project: Project }) {
  const t = useT()
  const f = fps(p)
  const stats: { value: string; label: string; tip?: string }[] = []
  if (p.playtime) stats.push({ value: p.playtime, label: t("library.hero.playtime") })
  if (p.personal_fps != null)
    stats.push({ value: `${p.personal_fps.toFixed(1)} fps`, label: t("library.hero.personalFps") })
  if (f != null) stats.push({ value: `${f} fps`, label: t("library.hero.average") })
  if (p.render != null && (p.render > 0 || f != null))
    stats.push({ value: `${Math.round(p.render * 100)}%`, label: t("library.hero.accuracy"), tip: t("library.hero.accuracyTip") })
  if (p.gpu.length) stats.push({ value: gpuText(p.gpu), label: t("library.hero.madeFor") })
  if (!stats.length) return null
  return (
    <dl className="mt-6 flex flex-wrap items-stretch gap-y-3">
      {stats.map((s, i) => {
        const body = (
          <div className={cn("flex flex-col-reverse", i > 0 && "border-l border-line-2 pl-6", i < stats.length - 1 && "pr-6", s.tip && "cursor-help rounded-xs")} tabIndex={s.tip ? 0 : undefined}>
            <dt className="text-caption text-fg-3">{s.label}</dt>
            <dd className="font-display text-section font-semibold tracking-[-0.01em] text-fg tabular-nums">{s.value}</dd>
          </div>
        )
        return s.tip ? <Tooltip key={s.label} label={s.tip}>{body}</Tooltip> : <div key={s.label} className="contents">{body}</div>
      })}
    </dl>
  )
}

function MoreMenu({ project: p }: { project: Project }) {
  const t = useT()
  const open = useStore((s) => s.open)
  const screenshot = useStore((s) => s.screenshot)
  const jobRunning = useStore((s) => s.snap!.job.running)
  const busy = useStore((s) => s.snap!.job.running || s.snap!.active_builds > 0)
  const include60 = useStore((s) => s.snap!.settings.include_exact_60_fps)
  const filesOk = useStore((s) => s.snap!.files.ok)
  const warning = useUpdateWarning(p.repo)
  return (
    <Menu>
      <Tooltip label={t("library.hero.more")}>
        <MenuTrigger asChild>
          <Button variant="secondary" size="icon-lg" aria-label={t("library.hero.more")}>
            <MoreHorizontal />
          </Button>
        </MenuTrigger>
      </Tooltip>
      <MenuContent>
        {p.playtime && (
          <>
            <MenuItem disabled={busy} onSelect={() => void run({ type: "reset_personal_fps", repo: p.repo })}>
              {t("library.hero.resetPersonalFps")}
            </MenuItem>
            <MenuItem onSelect={() => void run({ type: "set_include_exact60_fps", include: !include60 })}>
              {t(include60 ? "library.hero.exclude60Fps" : "library.hero.include60Fps")}
            </MenuItem>
          </>
        )}
        {p.installed && p.kind === "git" && (
          <MenuItem disabled={p.checking} onSelect={() => void run({ type: "check_repo", repo: p.repo })}>
            <RefreshCw /> {t("library.menu.checkUpdates")}
          </MenuItem>
        )}
        {p.installed && !p.standalone && p.kind !== "local" && (
          <MenuItem disabled={busy || !filesOk} onSelect={() => void run({ type: "warm", repo: p.repo })}>
            <Wrench /> {t("library.menu.warm")}
          </MenuItem>
        )}
        {p.installed && p.kind === "git" && (
          <MenuItem disabled={jobRunning || !!p.build_job?.running} onSelect={warning.ask}>
            <RotateCcw /> {t("library.menu.reinstall")}
          </MenuItem>
        )}
        {!screenshot && (
          <MenuItem onSelect={() => void run({ type: "open", what: "project_folder", repo: p.repo })} disabled={!p.installed}>
            <FolderOpen /> {t("library.menu.showInFolder")}
          </MenuItem>
        )}
        {p.web_url && !screenshot && (
          <MenuItem
            onSelect={() =>
              copyText(p.web_url!)
                .then(() => toast.success(t("library.menu.linkCopied")))
                .catch((error) => toast.error(String(error)))
            }
          >
            <Copy /> {t("library.menu.copyLink")}
          </MenuItem>
        )}
        {(p.installed && p.kind !== "local") || p.custom ? <MenuSeparator /> : null}
        {p.installed && p.kind !== "local" && (
          <MenuItem tone="danger" disabled={busy} onSelect={() => open({ kind: "uninstall", repo: p.repo })}>
            <Trash2 /> {t("library.menu.uninstall")}
          </MenuItem>
        )}
        {p.custom && p.kind === "git" && (
          <MenuItem tone="danger" onSelect={() => void run({ type: "remove_custom", repo: p.repo }, t("library.menu.removed"))}>
            <X /> {t("library.menu.remove")}
          </MenuItem>
        )}
      </MenuContent>
      {warning.dialog}
    </Menu>
  )
}
