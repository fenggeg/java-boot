import {useCallback, useEffect, useMemo, useState} from "react";
import {App, Button, Modal, Segmented, Tooltip} from "antd";
import {Activity, Copy} from "./Icons";
import * as api from "../api";
import type {JvmDiagResult, JvmDiagTool, Service} from "../types";

interface Props {
  open: boolean;
  service: Service | null;
  onClose: () => void;
}

const TOOL_OPTIONS: { label: string; value: JvmDiagTool }[] = [
  { label: "线程转储", value: "thread_dump" },
  { label: "堆直方图", value: "jmap_histo" },
  { label: "GC 直方图", value: "jcmd_gc" },
  { label: "JVM 参数", value: "jcmd_vm" },
  { label: "系统属性", value: "jinfo_sysprops" },
];

const TOOL_HINT: Record<JvmDiagTool, string> = {
  thread_dump: "jstack -l：全线程转储（含锁信息），排查死锁/线程阻塞",
  jmap_histo: "jmap -histo：堆对象直方图，定位内存泄漏大户",
  jcmd_gc: "jcmd GC.class_histogram：类直方图（JDK 9+ 等价物）",
  jcmd_vm: "jcmd VM.flags：JVM 启动参数与生效 flags",
  jinfo_sysprops: "jinfo -sysprops：系统属性全量输出",
};

/** JVM 诊断弹窗：对运行中服务执行 jstack/jmap/jcmd，输出独立展示不进业务日志 */
export default function JvmDiagModal({ open, service, onClose }: Props) {
  const { message } = App.useApp();
  const [tool, setTool] = useState<JvmDiagTool>("thread_dump");
  const [running, setRunning] = useState(false);
  const [result, setResult] = useState<JvmDiagResult | null>(null);

  // 打开时重置上次结果
  useEffect(() => {
    if (open) setResult(null);
  }, [open]);

  const run = useCallback(async () => {
    if (!service || running) return;
    setRunning(true);
    try {
      const r = await api.runJvmDiagnostic(service.id, tool);
      setResult(r);
    } catch (e) {
      message.error(`JVM 诊断失败: ${api.toErrMsg(e)}`);
    } finally {
      setRunning(false);
    }
  }, [service, tool, running, message]);

  const copyOutput = useCallback(() => {
    if (!result) return;
    navigator.clipboard
      .writeText(result.output)
      .then(() => message.success("已复制诊断输出"))
      .catch(() => message.error("复制失败"));
  }, [result, message]);

  const lineCount = useMemo(
    () => result?.output.split("\n").length ?? 0,
    [result],
  );

  return (
    <Modal
      title={
        <span style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <Activity size={14} style={{ color: "var(--blue)" }} />
          JVM 诊断 — {service?.name ?? ""}
        </span>
      }
      open={open}
      onCancel={onClose}
      width={760}
      footer={null}
      destroyOnClose
    >
      <div style={{ display: "flex", gap: 8, alignItems: "center", marginBottom: 12 }}>
        <Segmented
          size="small"
          value={tool}
          onChange={(v) => setTool(v as JvmDiagTool)}
          options={TOOL_OPTIONS}
        />
        <Button
          size="small"
          type="primary"
          loading={running}
          onClick={run}
          icon={<Activity size={12} />}
        >
          执行
        </Button>
        {result && (
          <Tooltip title="复制全部输出">
            <Button size="small" icon={<Copy size={12} />} onClick={copyOutput} />
          </Tooltip>
        )}
      </div>

      <div
        style={{
          fontSize: 12,
          color: "var(--text-3)",
          marginBottom: 8,
          fontFamily: "var(--font-mono)",
        }}
      >
        {TOOL_HINT[tool]}
      </div>

      {result && (
        <div
          style={{
            fontSize: 11,
            color: "var(--text-4)",
            marginBottom: 6,
          }}
        >
          {result.toolExe} · pid:{result.pid} · {lineCount} 行
        </div>
      )}

      <pre
        style={{
          maxHeight: 420,
          overflow: "auto",
          background: "var(--bg-2, rgba(127,127,127,.08))",
          borderRadius: 8,
          padding: 12,
          fontSize: 12,
          lineHeight: 1.55,
          margin: 0,
          fontFamily: "var(--font-mono)",
          whiteSpace: "pre-wrap",
          wordBreak: "break-all",
        }}
      >
        {running
          ? "执行中…（大堆 jmap 可能较慢，超时 60s）"
          : result?.output ?? "点击「执行」生成诊断输出"}
      </pre>
    </Modal>
  );
}
