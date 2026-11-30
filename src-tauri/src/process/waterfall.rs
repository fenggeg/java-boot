//! 启动瀑布图：分阶段记录 start() 耗时，前端可视化定位启动瓶颈。
//!
//! 数据流：
//! - `begin`：start() 入口记录 t0、清空旧阶段
//! - `mark`：阶段边界追加耗时（prepare/env/strategy/build/classpath/main_class/spawn）
//! - `mark_ready`：服务转 Running（日志解析或 actuator 探测）补最后一档 "ready"
//! - `get`：读取（启动中返回已收集的部分阶段，失败同样保留用于排障）

use std::collections::HashMap;
use std::time::Instant;

use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhaseTiming {
    /// 阶段名（prepare/env/strategy/build/classpath/main_class/args/spawn/ready）
    pub phase: String,
    /// 相对启动开始的偏移（ms）
    pub start_ms: u64,
    /// 该阶段耗时（ms）
    pub dur_ms: u64,
}

struct InFlight {
    t0: Instant,
    last: Instant,
    phases: Vec<PhaseTiming>,
}

/// 启动中的服务（begin 后未 ready）
static IN_FLIGHT: Lazy<Mutex<HashMap<String, InFlight>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));
/// 最近一次完成的启动瀑布（含 ready 阶段）
static COMPLETED: Lazy<Mutex<HashMap<String, Vec<PhaseTiming>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// start() 入口：重置该服务的瀑布数据
pub fn begin(service_id: &str) {
    let now = Instant::now();
    // 清掉上一次的完成数据，get() 优先返回本次启动的实时阶段
    COMPLETED.lock().remove(service_id);
    IN_FLIGHT.lock().insert(
        service_id.to_string(),
        InFlight { t0: now, last: now, phases: Vec::new() },
    );
}

/// 阶段边界：记录自上一阶段以来的耗时
pub fn mark(service_id: &str, phase: &str) {
    let now = Instant::now();
    let mut map = IN_FLIGHT.lock();
    let Some(st) = map.get_mut(service_id) else { return };
    let start_ms = (st.last - st.t0).as_millis() as u64;
    let dur_ms = (now - st.last).as_millis() as u64;
    st.phases.push(PhaseTiming {
        phase: phase.to_string(),
        start_ms,
        dur_ms,
    });
    st.last = now;
}

/// 服务转 Running：补 ready 阶段并归档。
///
/// 非 start() 发起的转 Running（恢复托管、恢复运行等）不会命中 IN_FLIGHT，安全幂等。
pub fn mark_ready(service_id: &str) {
    let mut in_flight = IN_FLIGHT.lock();
    let Some(st) = in_flight.remove(service_id) else { return };
    let now = Instant::now();
    let total_ms = (now - st.t0).as_millis() as u64;
    let prev_end = st.phases.last().map(|p| p.start_ms + p.dur_ms).unwrap_or(0);
    let mut phases = st.phases;
    phases.push(PhaseTiming {
        phase: "ready".to_string(),
        start_ms: prev_end,
        dur_ms: total_ms.saturating_sub(prev_end),
    });
    COMPLETED.lock().insert(service_id.to_string(), phases);
}

/// 读取瀑布数据：已完成 > 进行中 > 空
pub fn get(service_id: &str) -> Vec<PhaseTiming> {
    if let Some(v) = COMPLETED.lock().get(service_id) {
        return v.clone();
    }
    IN_FLIGHT
        .lock()
        .get(service_id)
        .map(|st| st.phases.clone())
        .unwrap_or_default()
}
