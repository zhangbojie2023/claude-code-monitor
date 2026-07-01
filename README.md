# claude-code-monitor

多终端 Claude Code 会话状态监控悬浮窗。Tauri 2 + React，双信号源（Claude 自维护的 sessions 目录 + 极简 hook 状态文件），三灯（红/黄/绿）动画直观反映每个 Claude Code 会话的实时状态。

## 工作原理

本工具采用**双信号源**设计，分工明确：

**信号源 1：`~/.claude/sessions/{pid}.json`（Claude 自维护）——管生命周期**

- 由 Claude Code 自己写入和删除，文件名是真实 claude 进程 PID
- 文件**出现** = 新会话启动 → 面板加一行
- 文件**消失** = 会话结束 → 面板 hold 一小段后移除该行
- 内容含 `sessionId`、`cwd`、`startedAt`、`status`(busy/idle)、`kind`、`entrypoint`，Tauri 后端读取后过滤 `kind=="interactive" && entrypoint=="cli"`

**信号源 2：hooks 写 `~/.claude-monitor/states/{session_id}.json`——管细粒度任务状态**

- 极简 hook 脚本只写 `{session_id, status, message, ts}` 四个字段，不捕获 PID、不回溯进程树
- 6 个 hook 事件对应 5 种红绿灯状态

两路信号在后端按 `session_id` 合并：sessions 目录给出"有哪些会话在跑 + 基础信息"，states 目录给出"每个会话当前细粒度状态"优先；sessions 文件本身的 `busy`/`idle` 作为兜底。

## 状态模型

| 状态 | 灯效 | 信号源 |
|------|------|--------|
| `startup` | 三灯全亮快闪 3 次 | `SessionStart(matcher=startup)` hook |
| `running` | 绿灯呼吸 | `PreToolUse` hook，或 sessions 文件 `status=busy` 兜底 |
| `completed` | 绿灯常亮 | `Stop` hook，或会话文件消失时默认 |
| `waiting` | 黄灯常亮 | `Notification(permission_prompt\|idle_prompt)` hook，或 sessions 文件 `status=idle` 兜底 |
| `error` | 红灯常亮 | `StopFailure` hook |

## 目录结构

```
claude-code-monitor/
├── hooks/state-reporter.sh        # 极简状态上报脚本（开发在此，Tauri 启动时自动部署到 ~/.claude/hooks/）
├── claude-settings-hooks.json     # hook 注册样例（Tauri 启动时自动合并到 ~/.claude/settings.json）
├── src/                           # React 前端
│   ├── App.tsx
│   ├── main.tsx
│   └── animations.css
├── src-tauri/                     # Tauri 2 Rust 后端
│   ├── Cargo.toml
│   ├── tauri.conf.json
│   ├── build.rs
│   ├── src/{lib.rs,main.rs}
│   └── icons/                     # 占位图标，生产前替换
├── index.html
├── package.json
├── vite.config.ts
└── tsconfig.json
```

## 环境要求

- **Node** 18+（推荐 20）：`nvm use system` 切到系统 Node
- **Rust** 1.70+：`rustc --version`
- **python3**：hook 脚本依赖（macOS 自带，Linux 通常预装）
- **系统依赖**：
  - macOS：Xcode Command Line Tools
  - Linux：`webkit2gtk-4.1`、`librsvg2`、`libssl-dev` 等（见 Tauri 2 官方文档）
  - Windows：WebView2（Win10/11 自带）

## 开发

```bash
# 切到系统 Node（如需）
nvm use system

# 安装前端依赖
npm install

# 启动 Tauri dev（自动拉起 Vite + Rust）
npx tauri dev
```

dev 模式会弹出 280×400 的透明无边框悬浮窗，始终置顶。首次启动时 Tauri 会自动：
1. 部署/更新 `~/.claude/hooks/state-reporter.sh`（旧版本会备份为 `.bak`）
2. 合并 hook 注册到 `~/.claude/settings.json`（先备份为 `.json.bak.<ts>`）
3. 创建 `~/.claude-monitor/states/` 目录
4. 删除旧版的 `~/.claude-monitor/sessions/` 目录（已废弃）

## 状态文件格式（旧版已废弃）

旧版使用 `~/.claude-monitor/sessions/{session_id}.json` 存储完整状态（含 PID），存在 PID 捕获 bug，已废弃。新方案改用上述 `~/.claude-monitor/states/` 目录，仅存细粒度状态，PID 由 Claude 自身的 sessions 文件提供。

## 手动验证（不依赖真实 Claude Code 会话）

```bash
mkdir -p ~/.claude-monitor/states

# 模拟 hook 写入一个 startup 状态（同时需要在 ~/.claude/sessions/ 有对应文件才会显示）
cat > ~/.claude-monitor/states/test-sid.json <<'EOF'
{"session_id":"test-sid","status":"startup","message":"Session started","ts":1782463930.0}
EOF

# 修改 status 字段测试各灯效：
#   startup  → 三灯快闪 3 次
#   running  → 绿灯呼吸
#   completed → 绿灯常亮
#   waiting  → 黄灯常亮
#   error    → 红灯常亮
```

注：面板只展示同时存在于 `~/.claude/sessions/` 的会话——单纯写 states 文件而没有对应的 claude 会话文件不会出现在面板上（除非该会话刚消失还在 hold 窗口内）。

## Hook 状态文件格式

`~/.claude-monitor/states/{session_id}.json`：

```json
{
  "session_id": "03cf754e-c14d-4886-bf8c-3d47a2ce509c",
  "status": "running",
  "message": "Running",
  "ts": 1782466753.123
}
```

- `status`：`startup` / `running` / `waiting` / `completed` / `error`
- `ts`：Unix 秒，超过 60s 视为不新鲜，回退到 sessions 文件兜底
- 文件由 hook 脚本用 `tmp + os.replace` 原子写入，后端不会读到半截 JSON

## 图标

`src-tauri/icons/` 当前是 1×1 透明 PNG 占位，仅供 dev 跑通。生产打包前生成完整图标集：

```bash
# 准备一张 1024×1024 的 PNG 作为源图标（命名为 app-icon.png）
npx @tauri-apps/cli icon ./app-icon.png
# 会在 src-tauri/icons/ 下生成各平台所需图标
```

