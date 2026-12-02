import { useT } from "@/i18n"
import type { Project } from "@/lib/types"

export function GraphicsTab({ project: p }: { project: Project }) {
  const t = useT()
  if (p.standalone) {
    return <p className="text-body text-fg-3">{t("library.graphics.standalone")}</p>
  }
  return (
    <div className="max-w-[760px] space-y-8">
      <p className="text-body text-fg-3">{t("library.graphics.f1Owns")}</p>
    </div>
  )
}
