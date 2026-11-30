import {useCallback, useEffect, useMemo, useState} from "react";
import {App, Input, Modal, Popconfirm, Table, Tag, Tooltip} from "antd";
import {Network, Refresh, Stop, Warning} from "./Icons";
import * as api from "../api";
import type {PortOwner} from "../types";

interface Props {
  open: boolean;
  onClose: () => void;
}

/** 端口工具：查看系统所有 LISTENING 端口占用，一键结束占用进程（排查「端口被占用」） */
export default function PortToolsModal({ open, onClose }: Props) {
  const { message } = App.useApp();
  const [ports, setPorts] = useState<PortOwner[]>([]);
  const [loading, setLoading] = useState(false);
  const [search, setSearch] = useState("");
  const [killingPid, setKillingPid] = useState<number | null>(null);

  const refresh = useCallback(async () => {
    setLoading(true);
    try {
      const list = await api.listListeningPorts();
      setPorts(list);
    } catch (e) {
      message.error(`查询端口失败: ${api.toErrMsg(e)}`);
    } finally {
      setLoading(false);
    }
  }, [message]);

  useEffect(() => {
    if (open) void refresh();
  }, [open, refresh]);

  const kill = useCallback(
    async (pid: number, processName: string) => {
      setKillingPid(pid);
      try {
        await api.killProcessByPid(pid);
        message.success(`已结束进程 ${processName} (${pid})`);
        await refresh();
      } catch (e) {
        message.error(`结束进程失败: ${api.toErrMsg(e)}`);
      } finally {
        setKillingPid(null);
      }
    },
    [refresh, message],
  );

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return ports;
    return ports.filter(
      (p) =>
        String(p.port).includes(q) ||
        String(p.pid).includes(q) ||
        p.processName.toLowerCase().includes(q),
    );
  }, [ports, search]);

  return (
    <Modal
      title={
        <span style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <Network size={15} style={{ color: "var(--blue)" }} />
          端口工具
        </span>
      }
      open={open}
      onCancel={onClose}
      width={640}
      footer={null}
      destroyOnClose
    >
      <div
        style={{
          display: "flex",
          gap: 8,
          alignItems: "center",
          marginBottom: 12,
        }}
      >
        <Input.Search
          size="small"
          allowClear
          placeholder="按端口 / PID / 进程名过滤…"
          value={search}
          onChange={(e) => setSearch(e.target.value)}
          style={{ flex: 1 }}
        />
        <Tooltip title="重新扫描">
          <button
            className="icon-btn sm"
            onClick={() => void refresh()}
            aria-label="刷新"
          >
            <Refresh size={13} />
          </button>
        </Tooltip>
      </div>

      <div
        style={{
          fontSize: 12,
          color: "var(--text-3)",
          marginBottom: 8,
          display: "flex",
          alignItems: "center",
          gap: 6,
        }}
      >
        <Warning size={12} style={{ color: "var(--text-4)" }} />
        共 {ports.length} 个监听端口，谨慎结束系统关键进程
      </div>

      <Table<PortOwner>
        size="small"
        rowKey={(r) => `${r.port}-${r.pid}`}
        loading={loading}
        dataSource={filtered}
        pagination={{
          pageSize: 15,
          size: "small",
          showTotal: (t) => `${t} 项`,
        }}
        scroll={{ y: 360 }}
        columns={[
          {
            title: "端口",
            dataIndex: "port",
            width: 90,
            render: (v: number) => <Tag color="blue">{v}</Tag>,
          },
          { title: "PID", dataIndex: "pid", width: 90 },
          {
            title: "进程",
            dataIndex: "processName",
            ellipsis: true,
            render: (v: string) => (
              <span style={{ fontFamily: "var(--font-mono)", fontSize: 12 }}>
                {v}
              </span>
            ),
          },
          {
            title: "",
            key: "kill",
            width: 80,
            render: (_, r) => (
              <Popconfirm
                title={`结束进程 ${r.processName} (${r.pid})？`}
                description="将结束该进程及其全部子进程"
                okText="结束"
                cancelText="取消"
                okButtonProps={{ danger: true, size: "small" }}
                cancelButtonProps={{ size: "small" }}
                onConfirm={() => kill(r.pid, r.processName)}
              >
                <button
                  className="icon-btn sm danger"
                  disabled={killingPid === r.pid}
                  aria-label="结束进程"
                  style={{ color: "var(--red)" }}
                >
                  <Stop size={11} />
                </button>
              </Popconfirm>
            ),
          },
        ]}
      />
    </Modal>
  );
}
