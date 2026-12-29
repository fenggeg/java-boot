import {App, Button, Divider, Drawer, Form, InputNumber, Switch, Typography} from "antd";
import {open as openDialog, save as saveDialog} from "@tauri-apps/plugin-dialog";
import {Activity, Download, Settings, Upload} from "./Icons";
import {useStore} from "../store";
import type {AppConfig} from "../types";
import {useEffect, useRef, useState} from "react";
import * as api from "../api";
import {clearRunData, getRunDataUsage, toErrMsg, type RunDataResult } from "../api";

const { Text } = Typography;

interface Props {
  open: boolean;
  onClose: () => void;
}

export default function SettingsDrawer({ open, onClose }: Props) {
  const config = useStore((s) => s.config);
  const updateConfig = useStore((s) => s.updateConfig);
  const init = useStore((s) => s.init);
  const { message, modal } = App.useApp();
  const [local, setLocal] = useState<AppConfig>(config);

  // 最近一次渲染的 local，供 save 在连续输入时合并增量，避免闭包陈旧值
  const localRef = useRef(local);
  localRef.current = local;
  // 防抖：InputNumber 每次击键都触发 onChange，改为 500ms 后统一落盘，减少 DB 写
  const timerRef = useRef<number | null>(null);
  const pendingRef = useRef<AppConfig | null>(null);

  // 运行数据占用展示与清除
  const [runData, setRunData] = useState<RunDataResult | null>(null);
  const [clearing, setClearing] = useState(false);

  // 开机自启（注册表）与导入导出状态
  const [autostart, setAutostart] = useState(false);
  const [autoBusy, setAutoBusy] = useState(false);
  const [ioBusy, setIoBusy] = useState(false);

  useEffect(() => {
    setLocal(config);
  }, [config]);

  useEffect(
    () => () => {
      if (timerRef.current) window.clearTimeout(timerRef.current);
    },
    []
  );

  const scheduleSave = (next: AppConfig) => {
    pendingRef.current = next;
    if (timerRef.current) window.clearTimeout(timerRef.current);
    timerRef.current = window.setTimeout(async () => {
      timerRef.current = null;
      pendingRef.current = null;
      try {
        await updateConfig(next);
      } catch (e) {
        message.error(`保存配置失败: ${toErrMsg(e)}`);
      }
    }, 500);
  };

  const save = (patch: Partial<AppConfig>) => {
    const next = { ...localRef.current, ...patch };
    setLocal(next);
    scheduleSave(next);
  };

  const handleClose = () => {
    // 关闭前落盘防抖窗口内未保存的修改
    if (timerRef.current) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
      if (pendingRef.current) {
        const pending = pendingRef.current;
        pendingRef.current = null;
        updateConfig(pending).catch((e) =>
          message.error(`保存配置失败: ${toErrMsg(e)}`)
        );
      }
    }
    onClose();
  };

  // 打开设置抽屉时拉取运行数据占用 + 开机自启状态
  useEffect(() => {
    if (!open) return;
    getRunDataUsage()
      .then(setRunData)
      .catch(() => setRunData(null));
    api
      .getAutostart()
      .then(setAutostart)
      .catch(() => setAutostart(false));
  }, [open]);

  const toggleAutostart = async (enabled: boolean) => {
    setAutoBusy(true);
    try {
      await api.setAutostart(enabled);
      setAutostart(enabled);
      message.success(enabled ? "已开启开机自启" : "已关闭开机自启");
    } catch (e) {
      message.error(`设置开机自启失败: ${toErrMsg(e)}`);
    } finally {
      setAutoBusy(false);
    }
  };

  const handleExportConfig = async () => {
    const path = await saveDialog({
      title: "导出配置",
      defaultPath: "javaboot-config.json",
      filters: [{ name: "JSON", extensions: ["json"] }],
    });
    if (!path) return;
    setIoBusy(true);
    try {
      await api.exportConfig(path);
      message.success(`配置已导出到 ${path}`);
    } catch (e) {
      message.error(`导出配置失败: ${toErrMsg(e)}`);
    } finally {
      setIoBusy(false);
    }
  };

  const handleImportConfig = (mode: "merge" | "replace") => {
    modal.confirm({
      title: mode === "replace" ? "覆盖导入配置？" : "合并导入配置？",
      content:
        mode === "replace"
          ? "将先停止全部运行中的服务，再清空当前全部项目/服务后按导入文件重建（不可恢复）。"
          : "按「项目根路径 + 服务名」匹配：已存在的服务更新配置，不存在的新建；导入文件中已脱敏的敏感值不会覆盖本机密钥。",
      okText: "选择文件",
      cancelText: "取消",
      okButtonProps: mode === "replace" ? { danger: true } : undefined,
      onOk: async () => {
        const path = await openDialog({
          title: "导入配置",
          multiple: false,
          directory: false,
          filters: [{ name: "JSON", extensions: ["json"] }],
        });
        if (!path || typeof path !== "string") return;
        setIoBusy(true);
        try {
          const report = await api.importConfig(path, mode);
          const summary = [
            `新建项目 ${report.projectsCreated}`,
            `新建服务 ${report.servicesCreated}`,
            `更新服务 ${report.servicesUpdated}`,
            `跳过 ${report.servicesSkipped}`,
          ].join("，");
          message.success(`导入完成：${summary}`);
          // 导入可能新建/删除项目与服务：完整重载 store，清掉已被删除服务的
          // 残留日志/runtime/openedTabs（仅 refreshServices 不会清理这些切片）。
          await init();
        } catch (e) {
          message.error(`导入配置失败: ${toErrMsg(e)}`);
        } finally {
          setIoBusy(false);
        }
      },
    });
  };

  const handleExportDiagnostics = async () => {
    const path = await saveDialog({
      title: "导出诊断包",
      defaultPath: `javaboot-diagnostics-${new Date()
        .toISOString()
        .slice(0, 19)
        .replace(/[:T]/g, "")}.json`,
      filters: [{ name: "JSON", extensions: ["json"] }],
    });
    if (!path) return;
    setIoBusy(true);
    try {
      await api.exportDiagnostics(path);
      message.success(`诊断包已导出到 ${path}`);
    } catch (e) {
      message.error(`导出诊断包失败: ${toErrMsg(e)}`);
    } finally {
      setIoBusy(false);
    }
  };

  const refreshRunData = async () => {
    try {
      setRunData(await getRunDataUsage());
    } catch (e) {
      message.error(`读取占用信息失败: ${toErrMsg(e)}`);
    }
  };

  const handleClearRunData = async () => {
    setClearing(true);
    try {
      const res = await clearRunData();
      setRunData(res);
      if (res.fileCount === 0 && res.totalBytes === 0) {
        message.success("运行数据已全部清除");
      } else {
        message.info(
          `仍有 ${res.fileCount} 个文件、${formatBytes(res.totalBytes)} 被运行中的服务占用，停止服务后可再清除`
        );
      }
    } catch (e) {
      message.error(`清除运行数据失败: ${toErrMsg(e)}`);
    } finally {
      setClearing(false);
    }
  };

  const formatBytes = (n: number) => {
    if (n < 1024) return `${n} B`;
    if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
    if (n < 1024 * 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
    return `${(n / 1024 / 1024 / 1024).toFixed(2)} GB`;
  };

  return (
    <Drawer
      title={
        <span style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <Settings size={14} style={{ color: "var(--blue)" }} />
          设置
        </span>
      }
      open={open}
      onClose={handleClose}
      width={420}
      destroyOnClose
    >
      <Form layout="vertical">
        <Divider orientation="left">端口检测</Divider>
        <Form.Item
          label="端口刷新间隔（秒）"
          tooltip="多久重新查询一次服务的监听端口"
        >
          <InputNumber
            min={1}
            max={30}
            value={local.port_refresh_interval_secs}
            onChange={(v) =>
              save({ port_refresh_interval_secs: v ?? 2 })
            }
            style={{ width: "100%" }}
          />
        </Form.Item>

        <Divider orientation="left">自动重启</Divider>
        <Form.Item
          label="防抖时间（秒）"
          tooltip="仅对已开启自动重启、且正在运行的服务生效：源码变更后等待该时长再编译重启；不会拉起已停止的服务"
        >
          <InputNumber
            min={1}
            max={30}
            value={local.auto_restart_debounce_secs}
            onChange={(v) =>
              save({ auto_restart_debounce_secs: v ?? 3 })
            }
            style={{ width: "100%" }}
          />
        </Form.Item>
        <Form.Item
          label="编译失败时停止旧进程"
          tooltip="关闭则编译失败时保留旧进程继续运行（默认）；开启则编译失败即下线服务"
        >
          <Switch
            checked={local.stop_on_compile_fail}
            onChange={(v) => save({ stop_on_compile_fail: v })}
          />
          <Text type="secondary" style={{ marginLeft: 12 }}>
            {local.stop_on_compile_fail
              ? "编译失败即停止旧进程，端口释放"
              : "编译失败时保留旧进程，服务不中断"}
          </Text>
        </Form.Item>
        <Form.Item
          label="开发模式懒加载（实验性）"
          tooltip="dev_mode 启动时注入 -Dspring.main.lazy-initialization=true，Bean 按需初始化，显著缩短 Spring 上下文启动时间；依赖 @PostConstruct 时序的应用可能出现初始化顺序问题"
        >
          <Switch
            checked={local.dev_lazy_init}
            onChange={(v) => save({ dev_lazy_init: v })}
          />
          <Text type="secondary" style={{ marginLeft: 12 }}>
            {local.dev_lazy_init
              ? "dev_mode 启动时启用 Spring 懒加载"
              : "关闭（默认），完整初始化所有 Bean"}
          </Text>
        </Form.Item>

        <Divider orientation="left">日志</Divider>
        <Form.Item
          label="单服务日志缓冲行数"
          tooltip="每个服务在内存中保留的最近日志行数，超出后丢弃最旧的"
        >
          <InputNumber
            min={1000}
            max={50000}
            step={1000}
            value={local.log_buffer_lines}
            onChange={(v) =>
              save({ log_buffer_lines: v ?? 10000 })
            }
            style={{ width: "100%" }}
          />
        </Form.Item>

        <Divider orientation="left">运行数据</Divider>
        <Form.Item
          label="软件生成数据"
          tooltip="软件为运行服务生成的日志镜像与 spec 快照（daemon 托管与本地托管均会写入），存放在软件自身数据目录（不再写入您的项目目录）。服务运行中可能处于占用状态，无法即时清除。"
        >
          <Text type="secondary">
            {runData
              ? `${runData.fileCount} 个文件，占用 ${formatBytes(runData.totalBytes)}`
              : "读取中…"}
          </Text>
        </Form.Item>
        <Form.Item>
          <Button
            size="small"
            onClick={refreshRunData}
            loading={clearing}
            style={{ marginRight: 8 }}
          >
            刷新
          </Button>
          <Button
            size="small"
            danger
            loading={clearing}
            onClick={handleClearRunData}
            disabled={!runData || (runData.fileCount === 0 && runData.totalBytes === 0)}
          >
            清除运行数据
          </Button>
        </Form.Item>

        <Divider orientation="left">退出行为</Divider>
        <Form.Item
          label="关闭应用时停止所有服务"
          tooltip="开启则退出时自动停止所有运行中的服务；关闭则服务继续运行"
        >
          <Switch
            checked={local.stop_all_on_exit}
            onChange={(v) => save({ stop_all_on_exit: v })}
          />
        </Form.Item>
        <Form.Item
          label="关闭窗口时最小化到托盘"
          tooltip="开启后点窗口关闭按钮不退出，仅隐藏到系统托盘（托盘菜单可退出或恢复窗口）"
        >
          <Switch
            checked={local.close_to_tray}
            onChange={(v) => save({ close_to_tray: v })}
          />
        </Form.Item>

        <Divider orientation="left">通用</Divider>
        <Form.Item
          label="开机自启"
          tooltip="注册到当前用户启动项（HKCU Run），开机后自动启动 JavaBoot"
        >
          <Switch
            checked={autostart}
            loading={autoBusy}
            onChange={toggleAutostart}
          />
        </Form.Item>

        <Divider orientation="left">配置</Divider>
        <Form.Item
          label="导入 / 导出"
          tooltip="把项目 + 服务 + 依赖关系打包成单文件 JSON，便于换机迁移；导出时敏感环境变量脱敏为 ******"
        >
          <Button
            size="small"
            icon={<Upload size={12} />}
            loading={ioBusy}
            onClick={handleExportConfig}
            style={{ marginRight: 8 }}
          >
            导出
          </Button>
          <Button
            size="small"
            icon={<Download size={12} />}
            loading={ioBusy}
            onClick={() => handleImportConfig("merge")}
            style={{ marginRight: 8 }}
          >
            合并导入
          </Button>
          <Button
            size="small"
            danger
            icon={<Download size={12} />}
            loading={ioBusy}
            onClick={() => handleImportConfig("replace")}
          >
            覆盖导入
          </Button>
        </Form.Item>

        <Divider orientation="left">诊断</Divider>
        <Form.Item
          label="诊断包"
          tooltip="导出环境、配置、运行态与最近日志的单文件 JSON，便于排障（不含明文密码）"
        >
          <Button
            size="small"
            icon={<Activity size={12} />}
            loading={ioBusy}
            onClick={handleExportDiagnostics}
          >
            导出诊断包
          </Button>
        </Form.Item>
      </Form>
    </Drawer>
  );
}
