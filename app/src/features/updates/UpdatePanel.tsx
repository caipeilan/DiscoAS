import { Icon } from "../../Icon";
import { t } from "../../i18n";
import type { Notice } from "../../hooks/useNotice";
import { openExternalUrl, type UpdateInfo } from "../../services/desktop";
import { useUpdateCheck } from "./useUpdateCheck";
import "./updates.css";

const repository = "https://github.com/caipeilan/DiscoAS";
export function UpdatePanel({ version, onUpdateAvailable, notice }: {
  version: string;
  onUpdateAvailable: (info: UpdateInfo) => void;
  notice: Notice;
}) {
  const { busy, check } = useUpdateCheck(onUpdateAvailable, notice);
  const link = (url: string) => { void openExternalUrl(url).catch(() => {}); };
  return (
    <section className="settings-section update-section" aria-label={t("版本与更新")}>
      <div className="update-heading">
        <h2>DiscoAS {version}</h2>
        <button className="button secondary" aria-disabled={busy} onClick={() => void check()}>
          <Icon name="refresh" />{t(busy ? "正在检查更新" : "检查更新")}
        </button>
      </div>
      <div className="update-links">
        <button className="button secondary" onClick={() => link(repository)}><Icon name="link" />{t("源码仓库")}</button>
        <button className="button secondary" onClick={() => link(`${repository}/releases`)}>{t("发布记录")}</button>
        <button className="button secondary" onClick={() => link(`${repository}/issues`)}>{t("问题反馈")}</button>
      </div>
    </section>
  );
}
