/**
 * 环境变量 & 覆盖属性：公共解析 / 序列化逻辑
 *
 * ServiceConfigModal 和 ProjectConfigModal 共享同一套逻辑，
 * 提取到此避免重复代码 & ID 碰撞。
 */

/** 带唯一 id 的环境变量条目（id 仅前端使用，不序列化） */
export interface EnvVarEntry {
  id: string;
  key: string;
  value: string;
  /** 敏感值：落盘时经 DPAPI 加密（仅当前 Windows 用户可解），导出/诊断时脱敏 */
  secret?: boolean;
  /**
   * 无法解密时后端回传的原始 `dpapi:<hex>` 密文。
   * 用户不修改值（value 仍为空）时原样回写，避免保存其他字段导致密文被覆盖。
   */
  encryptedValue?: string;
}

/** 带唯一 id 的覆盖属性条目（id 仅前端使用，不序列化） */
export interface OverrideEntry {
  id: string;
  key: string;
  value: string;
}

// 统一 ID 计数器，避免两个组件各自维护独立计数器导致 ID 碰撞
let idCounter = 0;

function nextId(prefix: string): string {
  idCounter += 1;
  return `${prefix}-${idCounter}`;
}

// ── 环境变量 ──────────────────────────────────

export function parseEnvVars(json: string | null | undefined): EnvVarEntry[] {
  if (!json || !json.trim()) return [];
  try {
    const arr = JSON.parse(json) as unknown;
    if (!Array.isArray(arr)) return [];
    return arr
      .filter(
        (x): x is Record<string, unknown> =>
          !!x && typeof x === "object" && typeof x.key === "string" && (x.key as string).trim().length > 0,
      )
      .map((x) => {
        const rawValue = String(x.value ?? "");
        const encrypted = rawValue.startsWith("dpapi:");
        return {
          id: nextId("env"),
          key: (x.key as string).trim(),
          // 无法解密的密文不回显到输入框；保存时若用户未输入新值则原样回写密文
          value: encrypted ? "" : rawValue,
          secret: x.secret === true || encrypted,
          ...(encrypted ? {encryptedValue: rawValue} : {}),
        };
      });
  } catch {
    return [];
  }
}

export function serializeEnvVars(list: EnvVarEntry[]): string | null {
  const cleaned = list
    .filter((x) => x.key.trim())
    // secret 仅在为 true 时写入，保持既有 JSON 兼容（后端把 secret 条目 DPAPI 加密）
    .map(({ key, value, secret, encryptedValue }) => {
      // 无法解密的原密文：用户未填新值则原样回写（后端识别 dpapi: 前缀跳过二次加密）
      if (encryptedValue && !value) {
        return { key, value: encryptedValue, secret: true };
      }
      return secret ? { key, value, secret: true } : { key, value };
    });
  if (cleaned.length === 0) return null;
  return JSON.stringify(cleaned);
}

// ── 覆盖属性 ──────────────────────────────────

export function parseOverrideProperties(
  json: string | null | undefined,
): OverrideEntry[] {
  if (!json || !json.trim()) return [];
  try {
    const arr = JSON.parse(json) as unknown;
    if (!Array.isArray(arr)) return [];
    return arr
      .filter(
        (x): x is Record<string, unknown> =>
          !!x && typeof x === "object" && typeof x.key === "string" && (x.key as string).trim().length > 0,
      )
      .map((x) => ({
        id: nextId("ovr"),
        key: (x.key as string).trim(),
        value: String(x.value ?? ""),
      }));
  } catch {
    return [];
  }
}

export function serializeOverrideProperties(list: OverrideEntry[]): string | null {
  const cleaned = list
    .filter((x) => x.key.trim())
    .map(({ key, value }) => ({ key, value }));
  if (cleaned.length === 0) return null;
  return JSON.stringify(cleaned);
}
