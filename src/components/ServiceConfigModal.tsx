import {useEffect, useMemo, useReducer, useState} from "react";
import {App, Divider, Form, Input, InputNumber, Modal, Segmented, Select, Switch, Tooltip} from "antd";
import {Settings} from "./Icons";
import * as api from "../api";
import {useStore} from "../store";
import type {Service} from "../types";
import {
  MEM_PRESETS,
  DEFAULT_PRESET_IDX,
  parseAll,
  matchPreset,
  buildMavenOpts,
  type PortConfig,
  type DebugConfig,
} from "../utils/jvmOpts";
import {
  parseOverrideProperties,
  serializeOverrideProperties,
  parseEnvVars,
  serializeEnvVars,
  type OverrideEntry,
  type EnvVarEntry,
} from "../utils/envVars";
import KvEditor from "./KvEditor";

interface Props {
  service: Service | null;
  onClose: () => void;
  onSaved: () => void;
}

// ── useReducer 状态管理 ───────────────────────────────────────

interface ConfigState {
  memMode: number;
  customXms: number | null;
  customXmx: number | null;
  portCfg: PortConfig;
  debugCfg: DebugConfig;
  restOpts: string;
  devMode: boolean;
  overrides: OverrideEntry[];
  envVars: EnvVarEntry[];
  dependencies: string[];
}

type ConfigAction =
  | { type: "set_memMode"; value: number }
  | { type: "set_customXms"; value: number | null }
  | { type: "set_customXmx"; value: number | null }
  | { type: "set_portCfg"; value: Partial<PortConfig> }
  | { type: "set_debugCfg"; value: Partial<DebugConfig> }
  | { type: "set_restOpts"; value: string }
  | { type: "set_devMode"; value: boolean }
  | { type: "set_overrides"; value: OverrideEntry[] }
  | { type: "set_envVars"; value: EnvVarEntry[] }
  | { type: "set_dependencies"; value: string[] }
  | { type: "load_service"; payload: Partial<ConfigState> };

const INITIAL_CONFIG: ConfigState = {
  memMode: DEFAULT_PRESET_IDX,
  customXms: 256,
  customXmx: 512,
  portCfg: { enabled: false, port: 8080 },
  debugCfg: { enabled: false, port: 5005, suspend: false },
  restOpts: "",
  devMode: false,
  overrides: [],
  envVars: [],
  dependencies: [],
};

function configReducer(state: ConfigState, action: ConfigAction): ConfigState {
  switch (action.type) {
    case "set_memMode":
      return { ...state, memMode: action.value };
    case "set_customXms":
      return { ...state, customXms: action.value };
    case "set_customXmx":
      return { ...state, customXmx: action.value };
    case "set_portCfg":
      return { ...state, portCfg: { ...state.portCfg, ...action.value } };
    case "set_debugCfg":
      return { ...state, debugCfg: { ...state.debugCfg, ...action.value } };
    case "set_restOpts":
      return { ...state, restOpts: action.value };
    case "set_devMode":
      return { ...state, devMode: action.value };
    case "set_overrides":
      return { ...state, overrides: action.value };
    case "set_envVars":
      return { ...state, envVars: action.value };
    case "set_dependencies":
      return { ...state, dependencies: action.value };
    case "load_service":
      return { ...state, ...action.payload };
    default:
      return state;
  }
}

export default function ServiceConfigModal({ service, onClose, onSaved }: Props) {
  const [form] = Form.useForm();
  const { message } = App.useApp();
  const [saving, setSaving] = useState(false);
  // 依赖列表异步加载未完成前禁止保存，避免把上一个服务的依赖写到当前服务
  const [depsLoading, setDepsLoading] = useState(false);

  const [cfg, dispatch] = useReducer(configReducer, INITIAL_CONFIG);

  // 获取同项目的其他服务列表（用于依赖编排下拉选项）
  const allServices = useStore((s) => s.services);

  useEffect(() => {
    if (service) {
      form.setFieldsValue({
        name: service.name,
        profiles: service.profiles ?? "",
      });
      const p = parseAll(service.maven_opts);
      const hit = matchPreset(p.xms, p.xmx);
      dispatch({
        type: "load_service",
        payload: {
          restOpts: p.rest,
          portCfg: p.port.enabled ? p.port : { enabled: false, port: 8080 },
          debugCfg: p.debug.enabled ? p.debug : { enabled: false, port: 5005, suspend: false },
          devMode: !!service.dev_mode,
          overrides: parseOverrideProperties(service.override_properties),
          envVars: parseEnvVars(service.env_vars),
          memMode: hit >= 0 ? hit : (p.xms || p.xmx ? -1 : DEFAULT_PRESET_IDX),
          customXms: p.xms ?? MEM_PRESETS[DEFAULT_PRESET_IDX]!.xms,
          customXmx: p.xmx ?? MEM_PRESETS[DEFAULT_PRESET_IDX]!.xmx,
        },
      });

      // 加载依赖列表：先同步清空旧值再异步拉取，消除「切换服务后
      // 旧依赖残留 + 快速保存」的竞态；加载期间禁用保存按钮
      dispatch({ type: "set_dependencies", value: [] });
      setDepsLoading(true);
      api.getServiceDependencies(service.id)
        .then((deps) => dispatch({ type: "set_dependencies", value: deps }))
        .catch(() => dispatch({ type: "set_dependencies", value: [] }))
        .finally(() => setDepsLoading(false));
    }
  }, [service, form]);

  const effectiveMem = useMemo(() => {
    if (cfg.memMode >= 0) return { xms: MEM_PRESETS[cfg.memMode]!.xms, xmx: MEM_PRESETS[cfg.memMode]!.xmx };
    return { xms: cfg.customXms, xmx: cfg.customXmx };
  }, [cfg.memMode, cfg.customXms, cfg.customXmx]);

  const finalOpts = useMemo(
    () => buildMavenOpts(effectiveMem.xms, effectiveMem.xmx, cfg.portCfg, cfg.debugCfg, cfg.restOpts),
    [effectiveMem, cfg.portCfg, cfg.debugCfg, cfg.restOpts]
  );

  const handleSave = async () => {
    if (!service) return;
    try {
      const values = await form.validateFields();
      setSaving(true);
      await api.updateService(
        service.id,
        values.name,
        undefined,
        finalOpts || null,
        values.profiles?.trim() || null,
        cfg.devMode,
        undefined,
        serializeOverrideProperties(cfg.overrides),
        serializeEnvVars(cfg.envVars),
      );
      // 保存依赖配置
      await api.setServiceDependencies(service.id, cfg.dependencies);
      message.success("配置已保存");
      onSaved();
      onClose();
    } catch (e) {
      if (e && typeof e === "object" && "errorFields" in e) return;
      message.error(`保存失败: ${api.toErrMsg(e)}`);
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal
      title={
        <span style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <Settings size={14} style={{ color: "var(--blue)" }} />
          服务配置 — {service?.name}
        </span>
      }
      open={!!service}
      onCancel={onClose}
      onOk={handleSave}
      okText="保存"
      cancelText="取消"
      confirmLoading={saving}
      okButtonProps={{ disabled: depsLoading }}
      width={600}
      destroyOnClose
    >
      <Form form={form} layout="vertical">
        <Form.Item
          label="服务名"
          name="name"
          rules={[{ required: true, message: "请输入服务名" }]}
        >
          <Input placeholder="服务显示名" />
        </Form.Item>

        <Divider style={{ marginTop: 16, marginBottom: 12 }}>JVM 内存</Divider>

        <Form.Item label="内存档位">
          <Segmented
            block
            value={String(cfg.memMode)}
            onChange={(v) => dispatch({ type: "set_memMode", value: Number(v) })}
            options={[
              ...MEM_PRESETS.map((p, i) => ({
                label: (
                  <span style={{ display: "inline-flex", flexDirection: "column", lineHeight: 1.1, minWidth: 56, alignItems: "center" }}>
                    <span>{p.label}</span>
                    <span style={{ fontSize: 11, opacity: 0.6 }}>{p.xms}/{p.xmx}m</span>
                  </span>
                ),
                value: String(i),
              })),
              {
                label: (
                  <span style={{ display: "inline-flex", flexDirection: "column", lineHeight: 1.1, minWidth: 56, alignItems: "center" }}>
                    <span>自定义</span>
                    <span style={{ fontSize: 11, opacity: 0.6 }}>手动</span>
                  </span>
                ),
                value: "-1",
              },
            ]}
          />
          <div style={{ marginTop: 6, fontFamily: "var(--font-mono)", fontSize: 11, color: "var(--text-3)", letterSpacing: "0.04em" }}>
            {cfg.memMode >= 0
              ? `${MEM_PRESETS[cfg.memMode]!.desc} · -Xms${MEM_PRESETS[cfg.memMode]!.xms}m -Xmx${MEM_PRESETS[cfg.memMode]!.xmx}m`
              : "手动指定初始 / 最大堆内存"}
          </div>
        </Form.Item>

        {cfg.memMode === -1 && (
          <div style={{ display: "flex", gap: 16, marginBottom: 8 }}>
            <Form.Item label="初始堆 -Xms (MB)" style={{ flex: 1, marginBottom: 0 }}>
              <InputNumber
                min={16} max={32768} step={64}
                value={cfg.customXms ?? undefined}
                onChange={(v) => dispatch({ type: "set_customXms", value: v as number | null })}
                style={{ width: "100%" }}
                placeholder="如 256"
              />
            </Form.Item>
            <Form.Item label="最大堆 -Xmx (MB)" style={{ flex: 1, marginBottom: 0 }}>
              <InputNumber
                min={16} max={32768} step={64}
                value={cfg.customXmx ?? undefined}
                onChange={(v) => dispatch({ type: "set_customXmx", value: v as number | null })}
                style={{ width: "100%" }}
                placeholder="如 512"
              />
            </Form.Item>
          </div>
        )}

        <Divider style={{ marginTop: 16, marginBottom: 12 }}>服务配置</Divider>

        {/* 开发快速启动 */}
        <div
          style={{
            display: "flex", alignItems: "center", gap: 12,
            padding: "10px 12px",
            background: "var(--surface-2)",
            border: "1px solid var(--border-2)",
            borderRadius: "var(--r-md)",
            marginBottom: 12,
          }}
        >
          <Switch
            size="small"
            checked={cfg.devMode}
            onChange={(v) => dispatch({ type: "set_devMode", value: v })}
          />
          <div style={{ flex: 1 }}>
            <div style={{ fontSize: 13, color: "var(--text)" }}>
              开发快速启动模式
              <Tooltip title="启用后：-XX:TieredStopAtLevel=1（只 C1 分层编译）、-XX:+AlwaysPreTouch、关 JMX / devtools 重启 / ANSI，冷启动可提速 20-40%。适合开发环境，不建议生产使用。">
                <span style={{ marginLeft: 6, color: "var(--text-3)", cursor: "help", fontSize: 11 }}>?</span>
              </Tooltip>
            </div>
            <div style={{ fontSize: 11, fontFamily: "var(--font-mono)", color: "var(--text-3)", letterSpacing: "0.04em" }}>
              TieredStopAtLevel=1 · AlwaysPreTouch · jmx=false · devtools.restart=false
            </div>
          </div>
        </div>

        {/* 端口可视化 */}
        <div
          style={{
            display: "flex", alignItems: "center", gap: 12,
            padding: "10px 12px",
            background: "var(--surface-2)",
            border: "1px solid var(--border-2)",
            borderRadius: "var(--r-md)",
            marginBottom: 12,
          }}
        >
          <Switch
            size="small"
            checked={cfg.portCfg.enabled}
            onChange={(enabled) => dispatch({ type: "set_portCfg", value: { enabled } })}
          />
          <div style={{ flex: 1 }}>
            <div style={{ fontSize: 13, color: "var(--text)" }}>服务端口</div>
            <div style={{ fontSize: 11, fontFamily: "var(--font-mono)", color: "var(--text-3)", letterSpacing: "0.04em" }}>
              -Dserver.port · 关闭则使用 application.yml 中的默认值
            </div>
          </div>
          <InputNumber
            min={1} max={65535}
            value={cfg.portCfg.port ?? undefined}
            disabled={!cfg.portCfg.enabled}
            onChange={(v) => dispatch({ type: "set_portCfg", value: { port: v as number | null } })}
            style={{ width: 100 }}
            placeholder="8080"
          />
        </div>

        {/* Debug 可视化 */}
        <div
          style={{
            display: "flex", alignItems: "center", gap: 12,
            padding: "10px 12px",
            background: "var(--surface-2)",
            border: "1px solid var(--border-2)",
            borderRadius: "var(--r-md)",
            marginBottom: 12,
          }}
        >
          <Switch
            size="small"
            checked={cfg.debugCfg.enabled}
            onChange={(enabled) => dispatch({ type: "set_debugCfg", value: { enabled } })}
          />
          <div style={{ flex: 1 }}>
            <div style={{ fontSize: 13, color: "var(--text)" }}>
              远程调试
              <Tooltip title="开启后 JVM 挂起等待调试器连接（suspend=n 则不等待）。IDE 连接 address=*:端口">
                <span style={{ marginLeft: 6, color: "var(--text-3)", cursor: "help", fontSize: 11 }}>?</span>
              </Tooltip>
            </div>
            <div style={{ fontSize: 11, fontFamily: "var(--font-mono)", color: "var(--text-3)", letterSpacing: "0.04em" }}>
              -agentlib:jdwp · {cfg.debugCfg.suspend ? "启动时挂起等待" : "不等待，立即启动"}
            </div>
          </div>
          <InputNumber
            min={1} max={65535}
            value={cfg.debugCfg.port ?? undefined}
            disabled={!cfg.debugCfg.enabled}
            onChange={(v) => dispatch({ type: "set_debugCfg", value: { port: v as number | null } })}
            style={{ width: 80 }}
            placeholder="5005"
          />
          <Tooltip title={cfg.debugCfg.suspend ? "当前：启动时挂起等待调试器" : "当前：不等待，立即启动"}>
            <Switch
              size="small"
              checked={cfg.debugCfg.suspend}
              disabled={!cfg.debugCfg.enabled}
              onChange={(suspend) => dispatch({ type: "set_debugCfg", value: { suspend } })}
              checkedChildren="挂起"
              unCheckedChildren="不等待"
            />
          </Tooltip>
        </div>

        <Form.Item
          label="Spring Profiles"
          name="profiles"
          tooltip="spring.profiles.active 值，如 dev、prod。多个用逗号分隔。"
        >
          <Input placeholder="如 dev（留空则不指定）" />
        </Form.Item>

        <Form.Item
          label="高级参数"
          tooltip="无法可视化的其余参数。以 -D/-X 开头的作 JVM 参数，-- 开头的作应用参数。"
        >
          <Input
            placeholder="如 -Dspring.devtools.restart.enabled=false --debug"
            value={cfg.restOpts}
            onChange={(e) => dispatch({ type: "set_restOpts", value: e.target.value })}
          />
        </Form.Item>

        <Divider style={{ marginTop: 16, marginBottom: 12 }}>依赖服务编排</Divider>

        <div style={{ marginBottom: 8, fontSize: 11, color: "var(--text-3)", lineHeight: 1.6 }}>
          配置当前服务启动前需要先启动的依赖服务。启动时会按拓扑排序自动按序拉起依赖链，已运行的依赖会被跳过。
          <Tooltip title="循环依赖会被后端检测并拒绝。只可选择同项目下的服务。">
            <span style={{ marginLeft: 6, color: "var(--text-3)", cursor: "help", fontSize: 11 }}>?</span>
          </Tooltip>
        </div>

        <Form.Item style={{ marginBottom: 0 }}>
          <Select
            mode="multiple"
            allowClear
            placeholder="选择需要先启动的服务（可选）"
            value={cfg.dependencies}
            onChange={(v) => dispatch({ type: "set_dependencies", value: v })}
            style={{ width: "100%" }}
            options={allServices
              .filter((s) => s.id !== service?.id && s.project_id === service?.project_id)
              .map((s) => ({ label: s.name, value: s.id }))}
            optionFilterProp="label"
          />
        </Form.Item>

        <Divider style={{ marginTop: 16, marginBottom: 12 }}>配置覆盖属性</Divider>

        <div style={{ marginBottom: 8, fontSize: 11, color: "var(--text-3)", lineHeight: 1.6 }}>
          以 <code style={{ color: "var(--blue)" }}>-Dkey=value</code> 注入 JVM 系统属性，
          Spring Boot 优先级高于 application.yml。常用于覆盖注册中心 IP、数据源、日志级别等。
        </div>

        <KvEditor
          entries={cfg.overrides}
          onChange={(v) => dispatch({ type: "set_overrides", value: v })}
          keyPlaceholder="key，如 spring.cloud.nacos.discovery.ip"
          valuePlaceholder="value，如 192.168.1.100"
          addText="添加属性"
        />

        <Divider style={{ marginTop: 16, marginBottom: 12 }}>环境变量</Divider>

        <div style={{ marginBottom: 8, fontSize: 11, color: "var(--text-3)", lineHeight: 1.6 }}>
          以 <code style={{ color: "var(--blue)" }}>KEY=VALUE</code> 注入子进程环境变量（mvn 编译 + java 运行）。
          服务级配置会覆盖项目级同名变量；也可覆盖 Launcher 内置的 JAVA_HOME / MAVEN_HOME / PATH 等。
        </div>

        <KvEditor
          entries={cfg.envVars}
          onChange={(v) => dispatch({ type: "set_envVars", value: v })}
          keyPlaceholder="key，如 FOO"
          valuePlaceholder="value，如 bar"
          addText="添加环境变量"
          secretToggle
        />

        {/* 最终合成预览 */}
        <div
          style={{
            marginTop: 4, padding: "8px 10px",
            background: "var(--surface-2)",
            border: "1px solid var(--border-2)",
            borderRadius: "var(--r-md)",
            fontFamily: "var(--font-code)",
            fontSize: 11,
            color: "var(--text-2)",
            lineHeight: 1.6,
            wordBreak: "break-all",
          }}
        >
          <span style={{ color: "var(--text-3)", marginRight: 8 }}>最终 maven_opts:</span>
          <span style={{ color: finalOpts ? "var(--blue)" : "var(--text-3)" }}>
            {finalOpts || "（空）"}
          </span>
        </div>
      </Form>
    </Modal>
  );
}
