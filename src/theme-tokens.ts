/** 与 styles/tokens.css 对齐的 antd Design Token — 单一事实来源（Nebula Console 多彩主题） */
export const lightAntdTokens = {
  colorPrimary: "#4f6ef7",
  colorBgContainer: "#ffffff",
  colorBgElevated: "#ffffff",
  colorBgBase: "#f3f5fc",
  colorText: "#171d33",
  colorTextSecondary: "#454f75",
  colorTextTertiary: "#67719b",
  colorBorder: "#ccd5e8",
  colorBorderSecondary: "#e2e7f3",
  colorSuccess: "#059669",
  colorWarning: "#d97706",
  colorError: "#e11d48",
  colorInfo: "#0891b2",
} as const;

export const darkAntdTokens = {
  colorPrimary: "#5b8cff",
  colorBgContainer: "#131829",
  colorBgElevated: "#1b2138",
  colorBgBase: "#0a0d16",
  colorText: "#e9edfa",
  colorTextSecondary: "#a3adcf",
  colorTextTertiary: "#707ba3",
  colorBorder: "#323c63",
  colorBorderSecondary: "#232b47",
  colorSuccess: "#34d399",
  colorWarning: "#fbbf24",
  colorError: "#fb7185",
  colorInfo: "#22d3ee",
} as const;

export const sharedAntdTokens = {
  borderRadius: 8,
  borderRadiusLG: 12,
  borderRadiusSM: 6,
  fontSize: 13,
  controlHeight: 30,
  fontFamily:
    '"Inter", "Segoe UI", "PingFang SC", "Microsoft YaHei", system-ui, sans-serif',
  wireframe: false,
} as const;