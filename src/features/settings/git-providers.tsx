import { useState } from "react"
import { GitBranch } from "lucide-react"
import { Button } from "@/components/ui/button"
import { Group, Row } from "@/components/ui/group"
import { Input } from "@/components/ui/input"
import { useT } from "@/i18n"
import { connectWorkbench, disconnectWorkbench } from "@/lib/api"
import { useStore } from "@/lib/store"

export function GitProvidersGroup() {
  const t = useT()
  const connected = useStore((state) => state.snap?.settings.github_workbench)
  const projects = useStore((state) => state.snap?.custom)
  const [testing, setTesting] = useState<string | undefined>()
  const [repository, setRepository] = useState<string | undefined>()
  const [branch, setBranch] = useState<string | undefined>()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState("")
  const testingRepo = testing ?? connected?.testing ?? ""
  const publicRepo = repository ?? connected?.repository ?? ""
  const publicBranch = branch ?? connected?.branch ?? "main"

  async function change(connect: boolean) {
    setBusy(true)
    setError("")
    try {
      if (connect) {
        const link = await connectWorkbench(testingRepo, publicRepo.trim(), publicBranch.trim())
        setTesting(link.testing)
        setRepository(link.repository)
        setBranch(link.branch)
      } else {
        await disconnectWorkbench()
      }
    } catch (problem) {
      setError(String(problem))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Group title={t("settings.gitProviders.title")}>
      <Row label="GitHub" hint={connected ? t("settings.gitProviders.connected", { account: connected.account }) : t("settings.gitProviders.credentialHint")} />
      <Row label={t("settings.gitProviders.testing")}>
        <select value={testingRepo} onChange={(event) => setTesting(event.target.value)} aria-label={t("settings.gitProviders.testing")} className="max-w-full rounded border border-line bg-fill-1 px-2 py-1 text-body">
          <option value="">{t("common.choose")}</option>
          {projects?.filter((project) => project.kind === "git").map((project) => <option key={project.repo} value={project.repo}>{project.name}</option>)}
        </select>
      </Row>
      <Row label={t("settings.gitProviders.repository")}>
        <Input value={publicRepo} onChange={(event) => setRepository(event.target.value)} aria-label={t("settings.gitProviders.repository")} placeholder={t("settings.gitProviders.repositoryPlaceholder")} />
      </Row>
      <Row label={t("settings.gitProviders.branch")}>
        <Input value={publicBranch} onChange={(event) => setBranch(event.target.value)} aria-label={t("settings.gitProviders.branch")} />
      </Row>
      <Row label={t("settings.gitProviders.link")} hint={error || undefined}>
        {connected && <Button variant="ghost" disabled={busy} onClick={() => void change(false)}>{t("settings.gitProviders.disconnect")}</Button>}
        <Button disabled={busy || !testingRepo || !publicRepo.trim() || !publicBranch.trim()} onClick={() => void change(true)}>
          <GitBranch />{t(busy ? "settings.gitProviders.connecting" : "settings.gitProviders.connect")}
        </Button>
      </Row>
    </Group>
  )
}
