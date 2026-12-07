import { useEffect, useRef, useState } from "react";
import { Reveal } from "../../components/Motion";
import { PlatformIcon } from "../../components/PlatformIcon";
import { Icon } from "../../Icon";
import { errorText, t } from "../../i18n";
import type { Notice } from "../../hooks/useNotice";
import { sourceIdentity, sourceKey } from "../library/libraryModel";
import { addAccountPlaylist, beginAccountLogin, listAccounts, logoutAccount, onDesktopEvent, openExternalUrl, removeAccountPlaylist } from "../../services/desktop";
import { platforms } from "../../types";
import type { AccountPlaylist, LibraryPatch, PlatformAccount, Recommendation } from "../../types";
import "./login.css";

const statuses = {
  cli_missing: "未安装 CLI", setup: "未配置 CLI", unavailable: "连接失败",
  signed_out: "未登录", connected: "已登录",
};
const names = { daily: "每日推荐", fm: "私人漫游" };
const addLabels = { daily: "添加每日推荐至歌单", fm: "添加私人漫游至歌单" };

export function AccountList({ accounts, pending, waiting, refresh, login, logout, add, remove, setup }: {
  accounts: PlatformAccount[];
  pending: boolean;
  waiting: string;
  refresh: () => void;
  login: (platform: string) => void;
  logout: (platform: string) => void;
  add: (platform: string, recommendation: Recommendation) => void;
  remove: (source: AccountPlaylist) => void;
  setup: (url: string) => void;
}) {
  const [closed, setClosed] = useState<Set<string>>(() => new Set());
  return <section className="account-list" aria-busy={pending}>
    {accounts.map(account => {
      const connected = account.status === "connected";
      const expandable = connected || account.sources.length > 0;
      const expanded = expandable && !closed.has(account.platform);
      const name = platforms.find(entry => entry.id === account.platform)?.label ?? account.platform;
      const menuId = `account-${account.platform}`;
      const header = <><PlatformIcon id={account.platform} size={24} /><strong>{t(name)}</strong>
        <span className="account-status">{account.name || t(statuses[account.status])}</span></>;
      return <article className="account-panel" key={account.platform}>
        <div className="account-heading">
          {expandable ? <button type="button" className="account-title account-disclosure" aria-expanded={expanded}
            aria-controls={menuId} onClick={() => setClosed(current => {
              const next = new Set(current);
              if (expanded) next.add(account.platform); else next.delete(account.platform);
              return next;
            })}>{header}<Icon name="chevron" size={15} /></button> : <div className="account-title">{header}</div>}
          {account.status === "signed_out" && (
            <button type="button" className="button compact secondary" disabled={pending}
              onClick={() => login(account.platform)}>{t(waiting === account.platform ? "重新扫码" : "扫码登录")}</button>
          )}
          {(account.status === "cli_missing" || account.status === "setup") && (
            <button type="button" className="button compact secondary" disabled={pending}
              onClick={() => setup(account.setupUrl)}>{t("安装与配置 CLI")}</button>
          )}
          {!connected && <button type="button" className="icon-button" aria-label={t("刷新登录状态")}
            title={t("刷新登录状态")} disabled={pending} onClick={refresh}><Icon name="refresh" size={16} /></button>}
        </div>
        <Reveal open={expanded}>
          <div className="account-options" id={menuId}>
            {connected && account.recommendations.map(recommendation => {
              const source = account.sources.find(source => source.recommendation === recommendation && source.currentAccount);
              return <div className="account-option" key={recommendation}>
                <span>{t(names[recommendation])}</span>
                {source ? <>
                  <button type="button" className="icon-button" aria-label={t("更新 {p0}", { p0: t(names[recommendation]) })}
                    title={t("更新歌单")} disabled={pending} onClick={() => add(account.platform, recommendation)}><Icon name="refresh" size={16} /></button>
                  <button type="button" className="icon-button delete-action" aria-label={t("删除 {p0}", { p0: t(names[recommendation]) })}
                    title={t("删除歌单")} disabled={pending} onClick={() => remove(source)}><Icon name="remove" size={16} /></button>
                </> : <button type="button" className="button compact secondary" disabled={pending}
                  onClick={() => add(account.platform, recommendation)}><Icon name="plus" size={15} />{t(addLabels[recommendation])}</button>}
              </div>;
            })}
            {account.sources.filter(source => !connected || !source.currentAccount).map(source =>
              <div className="account-option" key={sourceKey(source)}>
                <span>{t(names[source.recommendation])} · {source.ownerId}</span>
                <button type="button" className="icon-button delete-action" disabled={pending} title={t("删除歌单")}
                  aria-label={t("删除 {p0}", { p0: t(names[source.recommendation]) })}
                  onClick={() => remove(source)}><Icon name="remove" size={16} /></button>
              </div>
            )}
            {connected && <div className="account-option"><button type="button" className="button compact secondary"
              disabled={pending} onClick={() => logout(account.platform)}>{t("退出登录")}</button></div>}
          </div>
        </Reveal>
      </article>;
    })}
  </section>;
}

export function LoginView({ notice, applyLibraryPatch }: { notice: Notice; applyLibraryPatch: (patch: LibraryPatch) => Promise<void> }) {
  const [accounts, setAccounts] = useState<PlatformAccount[]>([]);
  const [pending, setPending] = useState(true);
  const [waiting, setWaiting] = useState("");
  const busy = useRef(false);
  const refresh = async () => {
    const next = await listAccounts();
    setAccounts(next);
    setWaiting(current => next.some(account => account.platform === current && account.status === "connected") ? "" : current);
  };
  const run = async (operation: () => Promise<unknown>) => {
    if (busy.current) return;
    busy.current = true;
    setPending(true);
    try { await operation(); await refresh(); }
    catch (error) { notice(errorText(error), true); }
    finally { busy.current = false; setPending(false); }
  };
  useEffect(() => {
    void run(async () => {});
    const subscription = onDesktopEvent("account-changed", () => { if (!busy.current) void run(async () => {}); });
    return () => { void subscription.then(stop => stop()).catch(() => {}); };
  }, []);
  useEffect(() => {
    if (!waiting) return;
    const end = Date.now() + 120_000;
    const timer = window.setInterval(() => {
      if (Date.now() > end) { setWaiting(""); return; }
      if (!busy.current) void run(async () => {});
    }, 3000);
    return () => window.clearInterval(timer);
  }, [waiting]);
  return <>
    <header className="page-header"><h1>{t("登录")}</h1></header>
    {!accounts.length && pending && <div role="status" aria-label={t("刷新登录状态")}><Icon name="refresh" className="spin" /></div>}
    <AccountList accounts={accounts} pending={pending} waiting={waiting}
      refresh={() => { void run(async () => {}); }}
      login={platform => { void run(async () => { await beginAccountLogin(platform); setWaiting(platform); }); }}
      logout={platform => { void run(() => logoutAccount(platform)); }}
      add={(platform, recommendation) => { void run(async () => applyLibraryPatch(await addAccountPlaylist(platform, recommendation))); }}
      remove={source => { void run(async () => applyLibraryPatch(await removeAccountPlaylist(sourceIdentity(source)))); }}
      setup={url => { void openExternalUrl(url).catch(error => notice(errorText(error), true)); }} />
  </>;
}
