import type { DesktopPreferences } from "../../types";
import { SettingRow } from "../../components/SettingsControls";
import { Select } from "../../components/Select";
import { t } from "../../i18n";

export function RenderingSettings({ value, onChange }: {
  value: DesktopPreferences["renderingMode"];
  onChange: (value: DesktopPreferences["renderingMode"]) => void;
}) {
  return <section className="settings-section">
    <h2>{t("渲染方式")}</h2>
    <SettingRow title={t("渲染方式")} description={t("渲染方式保存后重启生效。")}>
      <Select label={t("渲染方式")} value={value} options={[
        { value: "auto", label: t("自动（硬件加速）") },
        { value: "integrated", label: t("优先集显") },
        { value: "discrete", label: t("优先独显") },
        { value: "cpu", label: t("CPU 软件渲染") },
      ]} onChange={selected => onChange(selected as DesktopPreferences["renderingMode"])} />
    </SettingRow>
  </section>;
}
