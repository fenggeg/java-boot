import {useEffect, useState} from "react";
import {App, AutoComplete, Divider, Form, Input, Modal, Typography} from "antd";
import {File, FolderOpen} from "./Icons";
import {open} from "@tauri-apps/plugin-dialog";
import * as api from "../api";
import type {JdkInfo, MavenInfo, Project} from "../types";
import {parseEnvVars, serializeEnvVars, type EnvVarEntry} from "../utils/envVars";
import KvEditor from "./KvEditor";

const { Text } = Typography;

interface Props {
  project: Project | null;
  onClose: () => void;
  onSaved: () => void;
}

export default function ProjectConfigModal({
  project,
  onClose,
  onSaved,
}: Props) {
  const [form] = Form.useForm();
  const { message } = App.useApp();
  const [jdks, setJdks] = useState<JdkInfo[]>([]);
  const [mavens, setMavens] = useState<MavenInfo[]>([]);
  const [envVars, setEnvVars] = useState<EnvVarEntry[]>([]);
  const [saving, setSaving] = useState(false);
  const isOpen = !!project;
  const javaHomeValue = Form.useWatch("java_home", form) as string | undefined;

  // 配置的 JDK 路径不在已检测列表中：可能已失效（如 scoop 升级清理了旧版本目录）。
  // 启动时后端会自动修复/同版本回退并在服务日志说明，这里提前给出可见提示。
  const jdkStale =
    !!javaHomeValue?.trim() &&
    jdks.length > 0 &&
    !jdks.some(
      (j) => j.path.toLowerCase() === javaHomeValue.trim().toLowerCase()
    );

  useEffect(() => {
    if (project) {
      form.setFieldsValue({
        java_home: project.java_home ?? "",
        maven_home: project.maven_home ?? "",
        maven_settings: project.maven_settings ?? "",
      });
      setEnvVars(parseEnvVars(project.env_vars));
      api.detectJdks().then(setJdks).catch(() => setJdks([]));
      api.detectMavens().then(setMavens).catch(() => setMavens([]));
    } else {
      // 关闭时重置，避免下次打开闪现旧数据
      form.resetFields();
      setJdks([]);
      setMavens([]);
      setEnvVars([]);
    }
  }, [project, form]);

  const handlePickJdk = async () => {
    const selected = await open({
      directory: true,
      multiple: false,
      title: "选择 JDK 根目录（含 bin/java.exe）",
    });
    if (selected && typeof selected === "string") {
      form.setFieldValue("java_home", selected);
    }
  };

  const handlePickMaven = async () => {
    const selected = await open({
      directory: true,
      multiple: false,
      title: "选择 Maven 根目录（含 bin/mvn.cmd）",
    });
    if (selected && typeof selected === "string") {
      form.setFieldValue("maven_home", selected);
    }
  };

  const handlePickMavenSettings = async () => {
    const selected = await open({
      directory: false,
      multiple: false,
      title: "选择 Maven 配置文件（settings.xml）",
      filters: [{ name: "Maven 配置", extensions: ["xml"] }],
    });
    if (selected && typeof selected === "string") {
      form.setFieldValue("maven_settings", selected);
    }
  };

  const handleSave = async () => {
    if (!project) return;
    try {
      const values = await form.validateFields();
      setSaving(true);
      await api.updateProjectEnv(
        project.id,
        values.java_home?.trim() || null,
        values.maven_home?.trim() || null,
        values.maven_settings?.trim() || null,
        serializeEnvVars(envVars),
      );
      message.success("项目配置已保存");
      onSaved();
      onClose();
    } catch (e) {
      if (e && typeof e === "object" && "errorFields" in e) return;
      message.error(`保存失败: ${api.toErrMsg(e)}`);
    } finally {
      setSaving(false);
    }
  };

  const jdkOptions = [
    { value: "", label: "使用系统默认 (JAVA_HOME)" },
    ...jdks.map((j) => ({
      value: j.path,
      label: `${j.vendor} ${j.version} — ${j.path}`,
    })),
  ];

  const mavenOptions = [
    { value: "", label: "使用项目 mvnw 或系统 PATH" },
    ...mavens.map((m) => ({
      value: m.path,
      label: `${m.version} — ${m.path}`,
    })),
  ];

  return (
    <Modal
      title={
        <span style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <FolderOpen size={15} style={{ color: "var(--blue)" }} />
          项目环境配置 — {project?.name}
        </span>
      }
      open={isOpen}
      onCancel={onClose}
      onOk={handleSave}
      okText="保存"
      cancelText="取消"
      confirmLoading={saving}
      width={560}
      destroyOnClose
      maskClosable={false}
    >
      <Text type="secondary" style={{ display: "block", marginBottom: 16, fontSize: 12 }}>
        JDK、Maven 路径与 Maven 配置文件为项目级配置，对该项目下所有服务生效。
      </Text>
      <Form form={form} layout="vertical">
        <Form.Item
          label="JDK 路径"
          name="java_home"
          tooltip="该项目下所有服务使用的 JDK，留空则用系统 JAVA_HOME"
          extra={
            jdkStale ? (
              <Text type="warning" style={{ fontSize: 11 }}>
                该路径未在已检测 JDK 中找到（可能已失效）。启动时将自动修复或按主版本回退，并在服务日志中说明；建议重新选择。
              </Text>
            ) : jdks.length > 0 ? (
              <Text type="secondary" style={{ fontSize: 11 }}>
                检测到 {jdks.length} 个已安装 JDK
              </Text>
            ) : (
              <Text type="warning" style={{ fontSize: 11 }}>
                未检测到已安装 JDK，请手动指定
              </Text>
            )
          }
        >
          <AutoComplete
            options={jdkOptions}
            placeholder="留空使用系统 JAVA_HOME"
            filterOption={(input, option) =>
              (option?.label ?? "").toLowerCase().includes(input.toLowerCase())
            }
          >
            <Input
              suffix={
                <FolderOpen
                  onClick={handlePickJdk}
                  style={{ cursor: "pointer", color: "var(--blue)" }}
                />
              }
            />
          </AutoComplete>
        </Form.Item>

        <Form.Item
          label="Maven 路径"
          name="maven_home"
          tooltip="该项目下所有服务使用的 Maven，留空则优先用项目自带 mvnw.cmd，再退回系统 PATH"
          extra={
            mavens.length > 0 ? (
              <Text type="secondary" style={{ fontSize: 11 }}>
                检测到 {mavens.length} 个已安装 Maven
              </Text>
            ) : (
              <Text type="warning" style={{ fontSize: 11 }}>
                未检测到 Maven，将依赖项目自带 mvnw
              </Text>
            )
          }
        >
          <AutoComplete
            options={mavenOptions}
            placeholder="留空使用 mvnw 或系统 PATH"
            filterOption={(input, option) =>
              (option?.label ?? "").toLowerCase().includes(input.toLowerCase())
            }
          >
            <Input
              suffix={
                <FolderOpen
                  onClick={handlePickMaven}
                  style={{ cursor: "pointer", color: "var(--blue)" }}
                />
              }
            />
          </AutoComplete>
        </Form.Item>

        <Form.Item
          label="Maven 配置文件"
          name="maven_settings"
          tooltip="项目级自定义 settings.xml，通过 mvn -s 传入，对编译 / classpath 解析 / clean / 打包全部生效；留空则使用 Maven 默认配置"
          extra={
            <Text type="secondary" style={{ fontSize: 11 }}>
              用于镜像、私有仓库、本地仓库路径等未写入默认 settings.xml 的自定义配置
            </Text>
          }
        >
          <Input
            allowClear
            placeholder="留空使用默认 settings.xml（~/.m2 或 Maven conf）"
            suffix={
              <File
                onClick={handlePickMavenSettings}
                style={{ cursor: "pointer", color: "var(--blue)" }}
              />
            }
          />
        </Form.Item>

        <Divider style={{ marginTop: 16, marginBottom: 12 }}>环境变量</Divider>

        <div style={{ marginBottom: 8, fontSize: 11, color: "var(--text-3)", lineHeight: 1.6 }}>
          以 <code style={{ color: "var(--blue)" }}>KEY=VALUE</code> 注入子进程环境变量，
          对该项目下所有服务生效（mvn 编译 + java 运行）。服务级同名变量会覆盖此处配置。
        </div>

        <KvEditor
          entries={envVars}
          onChange={setEnvVars}
          keyPlaceholder="key，如 FOO"
          valuePlaceholder="value，如 bar"
          addText="添加环境变量"
          secretToggle
        />
      </Form>
    </Modal>
  );
}
