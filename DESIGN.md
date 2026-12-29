# JavaBoot Launcher — Design Spec v2「Nebula Console · 星云控制台」

> 方向：**多彩 + 动效**的本地服务控制台。深色为旗舰主题，浅色同源映射。
> 取代 v1「工程极简」方向（已废弃）：状态一眼可读之外，还要有品牌识别与操作愉悦感。
> 范围：桌面端主界面（TopBar · 侧栏 · 服务行 · 日志 · Modal/Drawer）+ 交互规范。

---

## 1. Objective

- 打开截图的第一印象：**有品牌感的多彩控制台**，不是灰阶工具页，也不是 iOS 设置页
- 运行 / 异常 / 停止 / 启动中在列表里 0.5 秒内可区分（颜色 + 光晕 + 文案三重编码）
- 每个操作都有即时反馈：hover 微动效、busy spinner、长操作常驻进度通知
- 键盘可达：Ctrl+K 直达任意服务，服务行可聚焦导航，Tab 可中键关闭

## 2. Product Context

| 项 | 值 |
|----|-----|
| 产品 | JavaBoot Launcher（Tauri 2 + React + antd 5） |
| 用户 | 本机跑多 Spring Boot 服务的后端/全栈开发者 |
| 主场景 | 看日志、启停服务、盯端口与异常、打包 |
| 现状基线 | `src/styles/tokens.css` + `src/theme-tokens.ts`（同源映射） |

---

## 3. Visual Foundations

### 3.1 色板（深海军蓝画布 + 多彩语义色 + 极光渐变）

**Dark（旗舰）**

| Token | 值 | 用途 |
|-------|-----|------|
| `--bg` | `#0a0d16` | 应用底 |
| `--surface` | `#131829` | 主面板、卡片、弹层 |
| `--surface-2` | `#1b2138` | 次级条、hover 底 |
| `--surface-3` | `#242c4a` | 更重填充 / 选中底 |
| `--border` / `--border-2` | `#232b47` / `#323c63` | 结构线 / 强分隔 |
| `--text` / `--text-2` / `--text-3` / `--text-4` | `#e9edfa` / `#a3adcf` / `#707ba3` / `#4d5678` | 文字四级 |
| `--blue` | `#5b8cff` | 链接、焦点、选中指示 |
| `--green` | `#34d399` | 运行中 |
| `--orange` | `#fbbf24` | 启动中/编译中/停止中 |
| `--red` | `#fb7185` | 错误/危险 |
| `--purple` / `--cyan` / `--pink` / `--teal` | `#c084fc` / `#22d3ee` / `#f472b6` / `#2dd4bf` | 图表与次级语义 |
| `--aurora-1/2/3` | `#6366f1` / `#a855f7` / `#06b6d4` | 极光渐变三段 |
| `--grad-brand` | `linear-gradient(135deg, aurora-1, aurora-2 55%, aurora-3)` | 主按钮、Tab 下划线、品牌字、进度条 |
| `--hue-1..6` | indigo/cyan/pink/amber/green/purple | 项目分组彩色标识（6 色循环） |

**Light**：画布 `#f3f5fc` / 面板 `#ffffff`，文字 `#171d33` 系，语义色加深保证对比
（green `#059669`、orange `#d97706`、red `#e11d48`、blue `#4f6ef7`），渐变三段同源。

规则：
- 彩色只用于**语义**（状态、分组、图表、品牌强调），不做无意义彩虹装饰
- 状态点存活态带光晕呼吸（`pulse-live`），光晕颜色 = 状态色
- `*-soft` 为淡色状态底（12–16% 透明度），不是 glow 装饰

### 3.2 字体

| 用途 | 栈 |
|------|-----|
| UI | `"Inter", "Segoe UI", "PingFang SC", "Microsoft YaHei", system-ui, sans-serif` |
| Mono | `"JetBrains Mono", "SF Mono", ui-monospace, Consolas, monospace` |

Scale：正文/列表 13、面板头 12/500、元数据 11–12 tabular-nums、日志 12 mono、
空态标题 18/700（渐变字）、统计大数字 18/700。

### 3.3 圆角与阴影

| Token | 值 | 用途 |
|-------|-----|------|
| `--r-sm` | 6px | 按钮、chip、输入、菜单项 |
| `--r-md` | 10px | 卡片、弹层、面板 |
| `--r-lg/xl` | 14px | Modal/Drawer、快速切换器 |
| `--r-pill` | 9999px | 状态点、计数徽标、进度条 |

阴影分层：`--shadow-sm/md/lg`；彩色光晕 `--glow-blue/green/orange/red` 仅用于
存活状态点、主按钮 hover、危险确认 hover。

### 3.4 动效

| 项 | 值 |
|----|-----|
| 默认时长 | `--dur-fast` 140ms / `--dur` 200ms |
| 常规曲线 | `--ease` cubic-bezier(0.16, 1, 0.3, 1) |
| 微交互曲线 | `--ease-spring` cubic-bezier(0.34, 1.56, 0.64, 1)（hover 上浮、按压回弹） |
| 状态点呼吸 | `pulse-live` 1.8s（仅存活态） |
| 启动中行 | `shimmer` 1.8s 微光扫过 |
| 空态背景 | `aurora-drift` 14s 极光光斑漂移 |
| 弹层入场 | `pop-in` 200ms scale 0.96→1 |
| 图表条 | `bar-grow` 450ms 生长 + 逐条 35ms 延迟 |
| 未读徽标 | `unread-pulse` 2s 扩散环 |

**必须**尊重 `prefers-reduced-motion`（tokens.css 全局降级）。
禁止：长于 400ms 的阻塞性入场动画、全屏交错 stagger、弹簧过冲用于布局位移。

### 3.5 状态色语义（服务状态）

| 状态 | 视觉 |
|------|------|
| stopped | 7px 实心圆 `--text-4` + 文案「已停止」 |
| running | `--green` + 光晕呼吸 + 「运行中」 |
| starting / recompiling / stopping | `--orange` + 呼吸 + 行内 shimmer + **实时计时** |
| error | `--red` + 呼吸 + 「异常」 |

### 3.6 组件语言摘要

| 元素 | 规则 |
|------|------|
| 主按钮 | 极光渐变实底 + 白字，radius 8，hover 上浮 1px + 蓝色光晕，active scale 0.97 |
| 次按钮 | surface + 1px border，hover 蓝字蓝边 |
| 危险 | 描边红；确认键实底红 + 红光晕 |
| 图标按钮 | 28/24px，hover 上浮 1px，active scale 0.94 |
| Tab | active 下划线为极光渐变 + 光晕；中键关闭 |
| 服务行 | hover translateX(2px)；active 蓝色淡底 + 左侧指示条；冲突红色指示条 |
| 项目分组 | 文件夹图标与计数徽标用分组 hue（6 色循环） |
| 端口 chip | hover 渐变底 + 光晕 + 上浮 |
| 输入 | focus 蓝边 + 3px ring；错误态红边 |
| 统计项 | 异常统计可点击直达异常服务 |

---

## 4. Interaction Spec（交互规范）

### 4.1 交互模型

IDE 式「侧栏服务树 + 多 Tab 日志」：
- 单击服务行 = 打开/切换日志 Tab（预览即打开，无预览态）
- 行内操作按钮 hover 显现；**右键 = 完整操作菜单**（与按钮共用 `useServiceActions`）
- 项目头右键 = 项目级操作菜单（与 More 下拉同一套 items）
- 所有长操作（批量启动/打包、单服务打包）有常驻 loading 通知，完成替换为结果

### 4.2 右键菜单矩阵

| 目标 | 菜单项 |
|------|--------|
| 服务行 | 启动/停止/重启（状态感知禁用）· 服务配置 · 自动重启(✓) · JVM 诊断 · 编译并启动 · 重新编译并启动 · 清理编译产物 · 打包 · 复制服务名 · 打开 target 目录 · 删除 |
| 项目头 | 全部启动 · 停止本项目 · 重新扫描 · 项目环境配置 · 打包全部服务 · 依赖拓扑图 · 删除项目 |
| 日志 Tab | 关闭 · 关闭其他 · 关闭全部 · 复制服务名 |
| 日志内容 | 复制选中 · 复制全部日志 · 搜索选中内容 · 清空日志 |

实现统一走 `components/ContextMenu.tsx`（固定坐标锚点 + antd Dropdown）。

### 4.3 快捷键

| 键 | 动作 |
|----|------|
| `Ctrl+K` | 快速切换器（模糊搜服务/项目，↑↓+Enter 打开） |
| `Ctrl+F` | 聚焦日志搜索框 |
| `Ctrl+W` | 关闭当前日志 Tab |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | 顺序/逆序切换 Tab |
| `Enter` / `Space`（服务行聚焦时） | 打开该服务日志 |
| `↑` / `↓`（服务行聚焦时） | 行间移动焦点 |
| `Enter` / `Shift+Enter`（日志搜索） | 下一个/上一个匹配 |
| `Esc`（日志搜索） | 清空搜索并失焦 |
| 鼠标中键（Tab） | 关闭该 Tab |

浏览器原生快捷键（刷新/缩放/DevTools/Backspace 后退）仍由 `main.tsx` 拦截。

### 4.4 反馈约定

- busy 按钮：对应图标替换为 `.jb-spinner`；自动重启 Switch 用 loading 态
- 批量启动/打包：`message.loading({key, duration: 0})` → 完成以同 key 替换为结果
- 正则搜索非法：输入框红边 + 「正则无效」提示（不过滤、不高亮，显式告知）
- JDK 配置失效：后端自动修复（scoop current）或同主版本回退，**服务日志可见说明**，
  修复路径回写项目配置；项目配置弹窗对失效路径给出黄色提示
- 删除类操作一律二次确认（modal.confirm / Popconfirm）

### 4.5 启动计时与瀑布

- 过程态（starting/recompiling/stopping）：行内橙色实时计时，100ms 跳动；
  锚点 = min(首次观察时刻, runtime.started_at)
- 点击计时/「启动 X.Xs」展开彩色瀑布 Popover：7 阶段各一色，条宽按耗时占比，
  进行中阶段呼吸动效；完成后定格总耗时

### 4.6 JVM 诊断

默认图表视图，可切原始输出：
- 线程转储 → 统计卡（总数/守护/阻塞/死锁）+ 状态分布环图 + 死锁红色告警
- 堆/GC 直方图 → 统计卡 + Top12 内存占用彩色条形图（内部类型名解码为 byte[] 等）
- VM.flags → 内存配置条形图（Xms/Xmx/元空间/代码缓存）+ flags 表（布尔着色、字节人性化）
- 系统属性 → 可过滤属性表
解析失败自动回退原始输出；复制按钮始终复制完整原始文本。

---

## 5. Accessibility

- 状态不只靠颜色：圆点旁保留中文标签；服务行 aria-label 含名称与状态
- 焦点可见：`:focus-visible` 用 `--shadow-focus` ring；统计项/服务行可 Tab 聚焦
- 正文对比：dark `#e9edfa` on `#131829` ≥ 12:1；`--text-4` 不用于关键信息
- 动效尊重 `prefers-reduced-motion`

## 6. Voice & Tone

- UI 文案短、工程化：「停止全部」「端口冲突」「全部启动」「正则无效」
- 空态：一句话 + 主 CTA（添加项目按钮），无营销口号
- 错误：原因优先，少感叹号；JDK 回退等环境变化必须解释「为什么」

## 7. Implementation Practices

- **单一 token 源**：CSS 变量在 `src/styles/tokens.css`；antd 在 `src/theme-tokens.ts`，数值同源
- 组件内禁止硬编码颜色，一律 `var(--*)`；图表色走 `--hue-*` / 语义色
- 服务操作逻辑集中在 `hooks/useServiceActions.tsx`，按钮/右键/快捷键共用
- 右键菜单统一 `ContextMenu`；新增菜单不得再复制锚点 hack
- 布局行为变更须同步更新本文件第 4 章

## 8. Anti-Patterns

- 无语义的彩虹装饰、大面积渐变铺底（渐变只给品牌强调/主按钮/图表）
- 干扰阅读的动效：阻塞入场 >400ms、全屏 stagger、布局位移弹簧
- 状态只靠颜色不靠文案
- 静默回退（JDK/构建策略变化必须在日志可见）
- 长操作无进度反馈