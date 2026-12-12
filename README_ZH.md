<div align="center">

# computer-use-everythings

**宿主机级 GUI 元编排 MCP Server —— 非沙盒、不抢鼠标焦点、真正并发操控。**

将你电脑上所有本地图形界面软件——尤其是桌面端 AI 客户端（**Antigravity**、**Claude Desktop**、**Cursor**、**ChatGPT**）以及办公软件（**Excel**、原生 macOS/Windows 应用）——统一封装为可被 Leader Agent 并发调度的 Sub-agent 与工具。

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Built%20with-Rust%20%2B%20Tauri-orange.svg)](#目录结构)
[![MCP](https://img.shields.io/badge/Protocol-MCP%20(rmcp)-brightgreen.svg)](#mcp-tool-接口一览)
[![Platform](https://img.shields.io/badge/Platform-macOS%20%7C%20Windows-lightgrey.svg)](#路线图)

[English](README.md) · [简体中文](README_ZH.md) · [AI 一键安装指南 (`install.md`)](install.md) · [架构文档](ARCHITECTURE.md)

</div>

---

## 为什么做 `computer-use-everythings`？

传统的 Computer Use Agent 往往存在三大痛点：**抢占鼠标和焦点**导致用户无法正常办公、**每一步都靠截图**消耗大量视觉 Token 且速度极慢，或者**被关在 Docker 沙盒里**无法直接操作用户日常登录好的真实软件。

**`computer-use-everythings` 采用全新的宿主机三层混合路由架构：**

- **拒绝沙盒，直连宿主机**：直接操作你日常使用的真实应用、真实本地环境与登录态。
- **去 CLI 化，GUI AI 协同**：不仅能跑命令行，更能直接调度多个带界面的 AI 桌面端（Antigravity、Claude Desktop 等），组成 **Leader Agent + 多 Sub-agent 并发协同网络**。
- **不抢鼠标/焦点 & 真并发**：你在前台正常写代码、看文档，后台多个 AI 桌面窗口通过 CDP 静默并发接收 Prompt、监测生成状态并回收完整 Markdown 回复（不使用剪贴板，完全避免冲突）。
- **三层混合路由** *(将“真正动鼠标”的比例压到 10% 以下)*：
  - **L1 协议与进程接口层（100% 静默、跨平台）**：Electron 类 AI 桌面端走 **CDP** 直接注入文本/读取 DOM；命令行走 Shell；Excel 走离线读写或进程接口（COM / JXA）。
  - **L2 系统无障碍树层（后台控件级）**：Windows `UIA` (`InvokePattern`) / `PostMessage`；macOS `AXUIElement` (`AXPress`)。
  - **L3 视觉与真键鼠兜底层**：仅针对自绘 UI 或冷门软件，优先 `element_id`，支持 `0~1000` 归一化坐标（屏蔽 HiDPI 缩放），并通过全局串行锁确保安全。
- **原生安全与多层防护**：
  - **全局紧急刹车（Kill Switch）**：基于 Tokio `CancellationToken`，覆盖全部 12 个 Tool，一键中断所有任务；默认禁止 LLM 在 MCP 内自行解除，需通过 Desktop UI 或鉴权 `/admin/kill-switch` 外部复位。
  - **词法级 `SafetyGuard` 拦截器**：解析 Shell 引号、管道与命令替换，精准拦截 `rm -rf` / `find -delete` / 管道进 Shell / 提权与凭证读取，同时避免误杀 `echo 'rm -rf /'`、`grep 'sudo'` 等正常开发命令；内置可扩展 `ImGateway` Trait（默认 fail-closed，附带飞书/Telegram 卡片构造器）。
  - **加固版 Streamable HTTP**：强制 `Host` / `Origin` 校验、默认启用 Bearer Token 鉴权并默认仅允许回环地址绑定。
- **极低上手门槛**：
  - **AI-First 安装**：把 [`install.md`](install.md) 直接丢给你的 AI，自动完成编译、带调试端口拉起应用与写入 MCP 配置。
  - **Tauri 桌面向导 + 托盘**：三步向导（权限检测 -> 自动扫描并带调试端口拉起目标应用 -> 一键写入 MCP 配置）+ 实时任务监控与紧急刹车按钮。

---

## 架构概览

```mermaid
flowchart TB
    Leader["Leader Agent / MCP 客户端<br/>(Codex / Claude / Antigravity / Cursor)"]
    Leader -->|"MCP (stdio / Streamable HTTP)"| Server["cue-mcp (crates/mcp-server)"]

    subgraph Core["MCP Server 核心"]
        Guard["SafetyGuard 词法风控 & 全局 Kill Switch<br/>(CancellationToken + Bearer/Origin 防护)"]
        Locks["三层并发锁管理器<br/>(无锁 | 应用/目标级 DashMap | 全局互斥锁)"]
    end

    Server --> Guard --> Locks

    Locks -->|"Tier 1: 无锁并发"| L1["L1: CDP Sub-agent 编排器<br/>(crates/cdp-agent) + Shell / 离线 Excel"]
    Locks -->|"Tier 2: 应用级串行"| L2["L2: 原生无障碍驱动<br/>(crates/os-driver)<br/>macOS AXUIElement / Windows UIA"]
    Locks -->|"Tier 3: 全局串行"| L3["L3: 光标归位键鼠兜底<br/>(0~1000 归一化坐标)"]

    Guard -.->|"可扩展审批接口 (fail-closed)"| IM["IM Gateway Trait<br/>(crates/im-gateway: 飞书 / Telegram)"]
    UI["Tauri 3 步引导向导 & 急停<br/>(crates/desktop-ui)"] -.-> Server
```

详见 [ARCHITECTURE.md](ARCHITECTURE.md)。

---

## 快速开始

### 方式一：AI-First 自动安装（推荐）

直接把下面这句话发给你的 AI 助手（**Codex / Claude / Antigravity / Cursor**）：

> “请阅读 https://github.com/LURENYUANSHI/computer-use-everythings 仓库的 `install.md`，帮我完成 `computer-use-everythings` 的编译、应用调试端口配置和 MCP 接入。”

### 方式二：手动编译运行

#### 1. 编译 MCP Server (`cue-mcp`)
```bash
git clone https://github.com/LURENYUANSHI/computer-use-everythings.git
cd computer-use-everythings
cargo build -p cue-mcp --release
```

#### 2. 带调试端口启动目标 AI 桌面端
为 Electron/Chromium 类桌面端开启本地 CDP 端口后，即可实现后台无感并发调度：

```bash
# macOS 示例
open -a "Antigravity" --args --remote-debugging-port=9222
open -a "Claude" --args --remote-debugging-port=9223

# 扫描并验证本地可接入的 CDP 目标
./target/release/cue-mcp --scan-cdp
```

#### 3. 写入 MCP 客户端配置
在你的 MCP 客户端配置文件（如 `claude_desktop_config.json` 或 Antigravity/Cursor MCP 设置）中添加：

```json
{
  "mcpServers": {
    "computer-use-everythings": {
      "command": "/绝对路径/computer-use-everythings/target/release/cue-mcp",
      "args": ["--transport", "stdio"]
    }
  }
}
```

也可以运行 `./target/release/cue-mcp --print-mcp-config` 自动输出可直接复制的配置 JSON。

---

## MCP Tool 接口一览

| Tool 名称 | 层级 | 并发锁层级 | 说明 |
| --- | --- | --- | --- |
| `preflight_permissions` | 核心 | 无锁完全并发 | **开局必调！** 启动时一次性检测并主动弹出系统无障碍/录屏权限授权引导，防止控制到一半被系统弹窗打断。 |
| `exec_command` | L1 | 无锁完全并发 | 执行宿主机命令行，内置超时控制、取消令牌与高危命令拦截。 |
| `list_cdp_targets` | L1 | 无锁完全并发 | 自动扫描本地端口，发现开启 CDP 调试接口的 AI 桌面应用与窗口。 |
| `cdp_observe` | L1 | 目标级串行 | 后台静默扫描任意开启 CDP 的 Electron/Chromium 应用可见 DOM（含开放 Shadow DOM），零抢焦点。 |
| `cdp_action` | L1 | 目标级串行 | 通过 CDP 事件后台静默点击、双击、右键、悬停、输入、按键、滚动或打开 `new_tab`，不动真鼠标与剪贴板。 |
| `dispatch_task` | L1 | 目标级串行 | 后台静默向目标 AI 桌面端注入 Prompt（不占剪贴板、不抢焦点）并立即返回 `task_id`。 |
| `wait_tasks` | L1 | 无锁并发 | 并发监听多个 `task_id` 的“生成中 -> 稳定确认 -> 生成完毕”状态机，回收完整 Markdown 回复。 |
| `window_control` | L1/L2 | 应用级 / 全局 | 列举窗口、拉起应用（支持附带 `--remote-debugging-port`）、聚焦（Tier-2+3）或优雅关闭窗口。 |
| `observe_screen` | L2/L3 | 应用级串行 | 观测界面状态，默认返回紧凑无障碍树文本（`tree`，省 50%–85% Token），支持 `compact=false` 全量 JSON。 |
| `gui_action` | L2/L3 | 应用 + 全局串行 | 统一键鼠与控件操作，优先按 `element_id` 触发，支持 `0~1000` 归一化坐标、组合键（`cmd+c`/`ctrl+a`）与光标归位兜底。 |
| `excel_control` | L1/L2 | 文件级 / 应用级 | 离线读写 `.xlsx`/`.xls`/`.ods`（规范路径加锁 + 原子写入 + 公式支持），并支持实时操控 Microsoft Excel（macOS AppleScript / Windows COM）。 |
| `kill_switch` | 核心 | 即时生效 | 查询或触发全局紧急刹车（`CancellationToken`）；复位需外部操作（Desktop UI 或鉴权 `/admin/kill-switch`）。 |

---

## 目录结构

```text
computer-use-everythings/
├── Cargo.toml                 # Cargo Workspace 根目录
├── install.md                 # 面向 AI Agent 的自动安装配置文档
├── ARCHITECTURE.md            # 系统架构与并发锁控设计详述
├── README.md / README_ZH.md   # 中英双语文档
└── crates/
    ├── mcp-server/            # `cue-mcp` 服务端：rmcp 工具注册、三层并发锁、高危拦截与 Kill Switch
    ├── cdp-agent/             # chromiumoxide CDP 发现、应用 Profile 与 Sub-agent 生命周期状态机
    ├── os-driver/             # 跨平台 OsDriver Trait（macOS / Windows 条件编译实现）
    ├── im-gateway/            # 飞书（WebSocket 长连接）/ Telegram 远程指令与卡片审批插件接口
    └── desktop-ui/            # Tauri v2 极简 3 步引导向导 + 托盘监控 + 紧急刹车界面
```

---

## 路线图

- [x] **v0.1 MVP 底座落地**
  - Rust Cargo Workspace 完整分层（`mcp-server`、`cdp-agent`、`os-driver`、`im-gateway`、`desktop-ui`）
  - 基于 `rmcp` 的 `stdio` MCP Server 及 8 个高内聚核心 Tool
  - Tokio 三层并发锁控模型（无锁 / `DashMap` 应用级串行 / 全局串行）
  - `SafetyGuard` 高危命令风控拦截 + 全局 `CancellationToken` 紧急刹车
  - `cdp-agent` 本地扫描发现与多窗口并发 `dispatch_task` / `wait_tasks` 状态机
  - Tauri 三步引导向导 UI + 面向 AI 的 `install.md`
- [x] **v0.2 深度系统无障碍、Excel 办公与 Streamable HTTP**
  - macOS 原生 `AXUIElement` / `AXPress` / `AXManualAccessibility` 后台树遍历、无焦点点击、前置权限预检（`preflight_permissions` / `--request-permissions`）与光标归位 `CGEvent` 兜底
  - Windows 原生 `UIA`（`UIInvokePattern` / `UIValuePattern` / `UITreeWalker`）+ 静默 `PostMessageW` + 隐藏桌面（`CreateDesktopW`）
  - Excel 离线无锁读写（`calamine` / `umya-spreadsheet`）+ 实时进程操控（Win COM / macOS AppleScript），统一封装为 `excel_control`
  - 通用 L1 Electron/Chromium 操控（`cdp_observe` / `cdp_action`）与 MCP **Streamable HTTP** 传输模式（`--transport http --bind 127.0.0.1:8787`）

> **定位原则**：保持克制、专注做好**纯宿主机级 MCP Server**，不做臃肿的全家桶外围服务，直接服务于你日常使用的 **Codex、Claude、Antigravity、Cursor** 等 Leader Agent。

---

## 参与贡献

欢迎提交 PR 和 Issue！详见 [CONTRIBUTING.md](CONTRIBUTING.md) —— 尤其欢迎补充新的 AI 桌面端 CSS 选择器 Profile、跨平台无障碍树适配和 IM 网关插件。

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。
