import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { errorText, t } from "../../i18n";
import type { Notice } from "../../hooks/useNotice";
import { openExternalUrl, type UpdateInfo } from "../../services/desktop";

export default function UpdateDialog({ info, close, notice }: {
  info: UpdateInfo;
  close: () => void;
  notice: Notice;
}) {
  const open = (url: string) => { void openExternalUrl(url).catch(error => notice(errorText(error), true)); };
  const releaseLink = (value: string) => {
    try {
      const url = new URL(value, info.releaseUrl);
      return url.protocol === "https:" ? url.href : "";
    } catch {
      return "";
    }
  };
  const { downloadUrl, fullDownloadUrl, releaseUrl } = info;

  return <div className="modal-backdrop" onClick={close}>
    <section className="dialog update-dialog" role="dialog" aria-modal="true" aria-labelledby="update-dialog-title"
      tabIndex={-1} onClick={event => event.stopPropagation()}>
      <div className="dialog-heading"><h2 id="update-dialog-title">{t("发现新版本 {p0}", { p0: info.latestVersion ?? "" })}</h2></div>
      {info.releaseNotes.trim() && <div className="update-release-notes" role="region" aria-label={t("更新说明")} tabIndex={0}>
        <Markdown remarkPlugins={[remarkGfm]} skipHtml urlTransform={releaseLink} components={{
          a: ({ href, title, children }) => href ? <a href={href} title={title} onClick={event => {
            event.preventDefault();
            open(href);
          }}>{children}</a> : children,
          img: ({ src, alt, title }) => src ? <img src={src} alt={alt ?? ""} title={title} loading="lazy" referrerPolicy="no-referrer" /> : alt,
        }}>{info.releaseNotes}</Markdown>
      </div>}
      <div className="dialog-actions">
        <button type="button" className="button secondary" data-autofocus onClick={close}>{t("关闭")}</button>
        {fullDownloadUrl && <button type="button" className={`button ${downloadUrl ? "secondary" : "primary"}`}
          onClick={() => open(fullDownloadUrl)}>{t("下载完整安装包")}</button>}
        {downloadUrl && <button type="button" className="button primary" onClick={() => open(downloadUrl)}>{t("下载安装包")}</button>}
        {!downloadUrl && !fullDownloadUrl && <button type="button" className="button primary" onClick={() => open(releaseUrl)}>{t("发布记录")}</button>}
      </div>
    </section>
  </div>;
}
