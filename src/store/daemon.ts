import type {StateCreator} from "zustand";
import * as api from "../api";
import type {DaemonSlice, Store} from "./types";

export const createDaemonSlice: StateCreator<
  Store,
  [],
  [],
  DaemonSlice
> = (set) => ({
  daemonConnected: false,
  daemonHello: null,
  daemonProcesses: [],
  daemonMetricsAt: null,

  setDaemonConnected: (connected) => set({ daemonConnected: connected }),
  setDaemonHello: (hello) => set({ daemonHello: hello }),
  setDaemonProcesses: (list) =>
    set({ daemonProcesses: list, daemonMetricsAt: Date.now() }),
  updateDaemonMetrics: (runId, cpu, mem) =>
    set((state) => {
      const idx = state.daemonProcesses.findIndex((p) => p.run_id === runId);
      const cur = state.daemonProcesses[idx];
      if (!cur) return {};
      const next = state.daemonProcesses.slice();
      const updated = { ...cur, cpu_usage: cpu, memory_mb: mem };
      next[idx] = updated;
      return { daemonProcesses: next, daemonMetricsAt: Date.now() };
    }),
  refreshDaemon: async () => {
    let connected = false;
    let hello: Store["daemonHello"] = null;
    let list: Store["daemonProcesses"] = [];
    try {
      hello = await api.getDaemonHello();
      connected = await api.getDaemonConnected();
      if (connected) {
        try {
          list = await api.reconcileDaemon();
        } catch {
          list = [];
        }
      }
    } catch {
      // 单次 IPC 失败不能让整个刷新 reject（每 4s 轮询会产生未处理拒绝，
      // 且 daemonProcesses 会停留在旧值）；回落到安全的离线状态。
      connected = false;
      hello = null;
      list = [];
    }
    set({
      daemonConnected: connected,
      daemonHello: hello,
      daemonProcesses: list,
      daemonMetricsAt: Date.now(),
    });
  },
});
