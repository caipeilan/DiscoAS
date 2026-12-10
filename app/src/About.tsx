import { t } from "./i18n";
import { AboutContent } from "./features/about/AboutContent";
import { UpdatePanel } from "./features/updates/UpdatePanel";
import type { Notice } from "./hooks/useNotice";
import type { UpdateInfo } from "./services/desktop";

export function About({ version, onUpdateAvailable, notice }: {
  version: string;
  onUpdateAvailable: (info: UpdateInfo) => void;
  notice: Notice;
}) {
  return <>
    <header className="page-header"><h1>{t("关于")}</h1></header>
    <UpdatePanel version={version} onUpdateAvailable={onUpdateAvailable} notice={notice} />
    <AboutContent />
  </>;
}
