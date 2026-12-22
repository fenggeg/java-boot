import {Button, Input, Tooltip} from "antd";
import {Lock, Plus, Trash} from "./Icons";

/**
 * 通用 key-value 行编辑器
 *
 * ServiceConfigModal（覆盖属性 / 环境变量）与 ProjectConfigModal（环境变量）
 * 共用的行式编辑器；secretToggle 开启时显示敏感值锁定按钮（DPAPI 加密标记）。
 */

/** 条目最小形状（OverrideEntry / EnvVarEntry 均满足） */
export interface KvEntry {
  id: string;
  key: string;
  value: string;
  secret?: boolean;
  /** 无法解密时后端回传的原始密文（用户不填新值时原样保留） */
  encryptedValue?: string;
}

interface Props<T extends KvEntry> {
  entries: T[];
  onChange: (next: T[]) => void;
  keyPlaceholder?: string;
  valuePlaceholder?: string;
  addText?: string;
  /** 显示敏感值锁定开关（环境变量用） */
  secretToggle?: boolean;
}

// 行 ID 计数器（与 utils/envVars.ts 的解析 ID 前缀区分，避免碰撞）
let kvRowSeq = 0;

function newKvRowId(): string {
  kvRowSeq += 1;
  return `kv-${Date.now()}-${kvRowSeq}`;
}

export default function KvEditor<T extends KvEntry>({
  entries,
  onChange,
  keyPlaceholder = "key",
  valuePlaceholder = "value",
  addText = "添加",
  secretToggle = false,
}: Props<T>) {
  const patch = (id: string, part: Partial<KvEntry>) => {
    onChange(entries.map((x) => (x.id === id ? ({ ...x, ...part } as T) : x)));
  };

  const remove = (id: string) => {
    onChange(entries.filter((x) => x.id !== id));
  };

  const add = () => {
    onChange([...entries, { id: newKvRowId(), key: "", value: "" } as T]);
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
      {entries.map((item) => (
        <div key={item.id} style={{ display: "flex", gap: 8, alignItems: "center" }}>
          <Input
            placeholder={keyPlaceholder}
            value={item.key}
            onChange={(e) => patch(item.id, { key: e.target.value })}
            style={{ flex: 1, fontFamily: "var(--font-mono)", fontSize: 12 }}
          />
          <span style={{ color: "var(--text-3)", fontSize: 12 }}>=</span>
          <Input
            placeholder={
              item.encryptedValue
                ? "无法解密，保存时保留原密文（输入新值可替换）"
                : valuePlaceholder
            }
            value={item.value}
            onChange={(e) => patch(item.id, { value: e.target.value })}
            style={{ flex: 1, fontFamily: "var(--font-mono)", fontSize: 12 }}
          />
          {secretToggle && (
            <Tooltip
              title={
                item.secret
                  ? "敏感值：落盘经 DPAPI 加密（仅当前 Windows 用户可解），配置导出/诊断包中脱敏为 ******"
                  : "标记为敏感值：落盘经 DPAPI 加密存储，导出/诊断时自动脱敏"
              }
            >
              <Button
                size="small"
                type="text"
                onClick={() => patch(item.id, { secret: !item.secret })}
                style={{ flexShrink: 0, padding: "0 6px", color: item.secret ? "var(--amber, #d97706)" : "var(--text-4)" }}
                aria-label="切换敏感值"
              >
                <Lock size={13} />
              </Button>
            </Tooltip>
          )}
          <Button
            size="small"
            type="text"
            danger
            onClick={() => remove(item.id)}
            style={{ flexShrink: 0, padding: "0 6px" }}
          >
            <Trash size={13} />
          </Button>
        </div>
      ))}
      <Button size="small" type="dashed" block onClick={add} style={{ marginTop: 2 }}>
        <Plus size={12} /> {addText}
      </Button>
    </div>
  );
}
