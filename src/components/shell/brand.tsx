import { PawPrint } from "lucide-react"
import { useRef } from "react"
import { toast } from "sonner"
import { t } from "@/i18n"
import { pawsUnlocked, unlockPaws, useTheme } from "@/lib/theme"

/** Sublaunch uses the original local Chrome S artwork. */
export function Brand() {
  const theme = useTheme()
  const clicks = useRef(0)
  // Seven clicks on the logo unlock a hidden look. Nothing else happens.
  const onLogo = () => {
    clicks.current += 1
    if (clicks.current < 7 || pawsUnlocked()) return
    unlockPaws()
    toast.success(t("shell.unlocked"))
  }
  return (
    <div className="flex items-center gap-2">
      <img
        src="/sublaunch-chrome-s.png"
        alt=""
        onClick={onLogo}
        data-tauri-drag-region="false"
        className="size-8 object-contain [-webkit-app-region:no-drag]"
        draggable={false}
      />
      <span className="flex items-baseline leading-none">
        {/* i18n-ignore: the first half of the Sublaunch wordmark */}
        <span className="font-display text-[17px] font-extrabold tracking-[-0.02em] text-fg">Sub</span>
        {/* i18n-ignore: the name "Sublaunch", in two styles */}
        <span className="ml-px font-script text-[21px] text-accent-fg">launch</span>
      </span>
      {theme === "paws" && <PawPrint aria-hidden className="ml-1 size-3.5 text-accent-fg" />}
    </div>
  )
}
