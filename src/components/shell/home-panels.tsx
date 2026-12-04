import { useState } from "react"
import { Plus } from "lucide-react"
import { useT } from "@/i18n"
import { run } from "@/lib/store"
import type { Project } from "@/lib/types"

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
