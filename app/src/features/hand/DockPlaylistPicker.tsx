import { useEffect, useState, type CSSProperties } from "react";
import { PlatformIcon } from "../../components/PlatformIcon";
import { Icon } from "../../Icon";
import { errorText, t } from "../../i18n";
import { getPlaylistChoices, setPlaylistChoices } from "../../services/desktop";
import type { PlaylistChoice, SourceIdentity } from "../../types";
import { sourceIdentity, sourceKey } from "../library/libraryModel";

export const playlistPickerId = "hand-playlist-picker";

export function DockPlaylistPicker({ style, upwards, close, load = getPlaylistChoices, apply = setPlaylistChoices }: {
  style: CSSProperties;
  upwards: boolean;
  close: () => void;
  load?: () => Promise<PlaylistChoice[]>;
  apply?: (sources: SourceIdentity[]) => Promise<unknown>;
}) {
  const [choices, setChoices] = useState<PlaylistChoice[]>([]);
  const [selected, setSelected] = useState<PlaylistChoice[]>([]);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    let active = true;
    void load().then(result => {
      if (!active) return;
      setChoices(result);
      setSelected(result.filter(item => item.enabled && item.selectable));
    }).catch(error => { if (active) setError(errorText(error)); })
      .finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, [load]);
  const confirm = async () => {
    if (!selected.length || saving) return;
    setSaving(true); setError("");
    try { await apply(selected.map(sourceIdentity)); close(); }
    catch (error) { setError(errorText(error)); }
    finally { setSaving(false); }
  };
  return <section id={playlistPickerId} className="hand-playlist-picker" data-hand-hit data-open data-upwards={upwards || undefined}
    aria-label={t("切换歌单")} aria-busy={loading || saving} role="dialog" style={style}
    onKeyDown={event => { if (event.key === "Escape" && !saving) { event.stopPropagation(); close(); } }}>
    <div className="control-popover hand-playlist-panel">
      <div className="hand-playlist-options">
        {loading && <Icon name="refresh" className="spin" />}
        {!loading && choices.length === 0 && !error && <span>{t("暂无歌单")}</span>}
        {choices.map(choice => {
          const checked = selected.includes(choice);
          return <label key={sourceKey(choice)} data-selected={checked || undefined}>
            <input type="checkbox" checked={checked} disabled={saving || !choice.selectable}
              onChange={() => setSelected(items => checked ? items.filter(item => item !== choice)
                : [...items.filter(item => item.platform === choice.platform), choice])} />
            <PlatformIcon id={choice.platform} size={16} />
            <span title={choice.title}>{choice.title}</span>
            {choice.starred && <Icon name="star" className="hand-playlist-star" size={15} />}
          </label>;
        })}
      </div>
      {error && <span className="inline-error" role="alert">{error}</span>}
      <div className="hand-playlist-actions">
        <button type="button" className="button compact secondary" disabled={saving} onClick={close}>{t("取消")}</button>
        <button type="button" className="button compact primary" disabled={loading || saving || selected.length === 0}
          onClick={() => { void confirm(); }}>{t("应用")}</button>
      </div>
    </div>
  </section>;
}
