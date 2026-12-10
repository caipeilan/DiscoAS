import { useEffect, useRef, useState } from "react";
import { checkForUpdates } from "../../services/desktop";
import type { UpdateInfo } from "../../services/desktop";
import { errorText } from "../../i18n";
import type { Notice } from "../../hooks/useNotice";

/** A button starts one public request; nothing runs on startup or in the background. */
export function useUpdateCheck(onUpdateAvailable: (info: UpdateInfo) => void, notice: Notice) {
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);
  const active = useRef(true);
  useEffect(() => {
    active.current = true;
    return () => { active.current = false; };
  }, []);
  const check = async () => {
    if (pending.current || !active.current) return;
    pending.current = true;
    setBusy(true);
    try {
      const info = await checkForUpdates();
      if (!active.current) return;
      if (info.status === "update_available") onUpdateAvailable(info);
      else notice(info.status === "up_to_date" ? "当前已是最新版本" : "暂时没有正式发布版本");
    } catch (error) {
      if (active.current) notice(errorText(error), true);
    } finally {
      pending.current = false;
      if (active.current) setBusy(false);
    }
  };
  return { busy, check };
}
