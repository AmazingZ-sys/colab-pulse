# ColabPulse

<p align="center">
  <img src="./public/logo.svg" width="96" height="96" alt="ColabPulse Logo" />
</p>

<p align="center">
  <strong>基于 Google 官方 <code>colab</code> CLI 的跨平台桌面控制台（macOS / Windows / Linux）</strong><br/>
  多账号并发隔离 · GPU 抢机轮询 · Google Drive 自动授权挂载 · 备份恢复进度监控 · 开/关机双端命令 · 实时硬件监控 · SSH 多端口保活 · 自动更新 · 防内存泄露
</p>

---

## 目录

- [核心特性](#核心特性)
- [环境要求](#环境要求)
- [安装与快速上手](#安装与快速上手)
- [功能使用指南](#功能使用指南)
  - [1. 多账号控制](#1-多账号控制)
  - [2. 实例创建与实时系统监控](#2-实例创建与实时系统监控)
  - [3. GPU 抢机轮询 (Sniper)](#3-gpu-抢机轮询-sniper)
  - [4. Google Drive 自动挂载与备份/恢复监控](#4-google-drive-自动挂载与备份恢复监控)
  - [5. SSH 多端口保活隧道](#5-ssh-多端口保活隧道)
  - [6. 开/关机自定义命令与本机同步钩子](#6-开关机自定义命令与本机同步钩子)
  - [7. 防内存泄露与资源诊断](#7-防内存泄露与资源诊断)
- [版本管理与自动更新](#版本管理与自动更新)
- [本地开发与三端手动打包](#本地开发与三端手动打包)
- [GitHub Actions 三端自动打包](#github-actions-三端自动打包)
- [常见问题排查](#常见问题排查)

---

## 核心特性

| 模块 | 能力说明 |
| :--- | :--- |
| **底层依赖 `colab` CLI** | 自动探测 macOS / Windows / Linux 下的 `colab` 与 `ssh`，内置一键安装/升级、macOS CA 证书修复、系统/本地代理自动探测与 `NO_PROXY` 回环保护 |
| **多账号并发控制** | 支持 OAuth2 浏览器一键回调、粘贴授权码、导入本机默认 CLI 账号、扫描导入 `~/.config/colab-cli/adc-*.json` 副账号；每账号独立 `credentials.json` (`0600`) 与 `sessions.json`，并发零冲突 |
| **抢机器轮询引擎** | 多账号池自动容灾 + 多机型阶梯降级（`H100 → G4 → A100 → L4 → T4 / TPU v6e1 / v5e1 / CPU` + `--high-mem`），抢到后自动联动 Drive 挂载、开机命令与 SSH 隧道 |
| **Google Drive 自动挂载** | 调用 `colab drivemount` 并脱离 TTY，自动打开浏览器授权页且后台每 2.5s 探测授权状态，授权完成后**自动续跑完成挂载** |
| **Drive 备份 / 恢复进度监控** | VM 端独立守护进程脱离内核执行（绝不阻塞 Jupyter 内核），支持增量同步、`.tar.gz` 压缩归档与自定义脚本，实时展示百分比、MB/s 速率曲线、文件数、ETA 与 DriveFS 落盘刷盘 |
| **开 / 关机自定义命令** | 支持云端 Colab VM 开/关机 Bash 脚本 + **本机双端联动钩子**（开机前本地 Push → 关机前本地核验 `BACKUP_MARKER` 落盘后再停机 → 停机后 Pull 回本机），失败可自动中止停机防丢数据 |
| **实时系统监控** | 周期采集 GPU 算力 / 显存 / 温度 / 功耗、CPU / Load、RAM、网络吞吐、磁盘与 Drive 空间、Top 进程，搭配轻量 SVG 实时趋势图 |
| **SSH 多端口保活隧道** | 单条压缩 SSH 隧道复用任意数量自定义端口（规避 Colab 单实例 1 条 SSH 上限），内置 ComfyUI / Toonflow Web / Toonflow MCP 预设、行内自定义增删端口、心跳保活、断线退避重连及 HTTP 429 自动 `--force` 恢复 |
| **版本管理 & 自动更新** | 内置 `tauri-plugin-updater` 签名自动更新（进度条 + 自动校验重启）+ GitHub Releases 自动回退检查，提供一键版本同步脚本 `pnpm version:bump` |
| **防内存泄露架构** | 固定容量 `BoundedRing` 环形缓冲区、`TaskRegistry` 取消令牌统一托管、Unix `killpg` / Windows `taskkill /F /T` 进程组回收、输出 2 MiB 硬上限、`RunEvent::Exit` 全量清理与实时 RSS 内存诊断面板 |

---

## 环境要求

1. **Google Colab CLI (`google-colab-cli`)**
   - 如本机尚未安装，打开 ColabPulse 后可在 **「设置 & 更新诊断」** 页面点击 **「一键安装/升级 CLI」**，或在终端手动执行：
     ```bash
     uv tool install google-colab-cli
     # 或
     pip install google-colab-cli
     ```
2. **OpenSSH 客户端**（用于 SSH 隧道保活，macOS / Windows 10+ / 常见 Linux 发行版均默认自带）。
3. **网络代理**（可选）：如使用 Clash / FlClash / Surge 等代理，应用默认开启**自动探测**（优先识别系统代理及 `7890 / 7897 / 6152 / 1087 / 10809` 端口），并自动注入 `NO_PROXY=127.0.0.1,localhost,::1` 防止回环转发被劫持。

---

## 安装与快速上手

### 方式一：直接下载三端安装包（推荐）

前往 [GitHub Releases](https://github.com/AmazingZ-sys/colab-pulse/releases) 下载对应平台安装包：

- **macOS (Apple Silicon / M1–M4)**：`ColabPulse_<version>_aarch64.dmg`
- **macOS (Intel)**：`ColabPulse_<version>_x64.dmg`
- **Windows (64 位)**：`ColabPulse_<version>_x64-setup.exe`（NSIS 安装向导）或 `.msi`
- **Linux (64 位)**：`.AppImage`（免安装通用） / `.deb`（Ubuntu/Debian） / `.rpm`（Fedora/RHEL）

> **macOS 首次打开提示“已损坏”或“无法验证开发者”时**（未做 Apple 公证的开源安装包常见提示），在终端执行一次解除隔离属性即可：
> ```bash
> xattr -cr /Applications/ColabPulse.app
> ```

### 方式二：快速体验 3 步走
1. 打开 **「多账号控制」**：点击 **「导入本机默认 CLI」**、**「扫描导入本机 ADC」** 或 **「添加 Google 账号」**（浏览器 OAuth2 一键回调授权）。
2. 打开 **「实例 & 监控」** 或 **「抢机轮询」**：选定账号与机型（如 `L4` / `A100` / `G4`），勾选自动挂载 Drive、开机命令与 SSH 隧道。
3. 在 **「SSH 隧道保活」** 点击打开或复制本地端口地址（如 `http://127.0.0.1:8188`、`http://127.0.0.1:13000`、`http://127.0.0.1:10589/mcp`）；用完点击 **「优雅关机」** 自动备份核验并清零计费。

---

## 功能使用指南

### 1. 多账号控制
- **独立隔离机制**：通过 OAuth2 添加或 ADC 导入的账号，凭据均以 `0600` 权限独立保存于应用数据目录，执行命令时动态注入 `GOOGLE_APPLICATION_CREDENTIALS` 与 `--auth=adc --config <sessions.json>`，多账号可同时开机、抢机、建隧道而互不覆盖。
- **支持 4 种接入方式**：
  1. **一键浏览器登录**：自动启动临时 `127.0.0.1` 回调服务并打开 Google 账号选择器，授权后自动保存。
  2. **粘贴授权码**：适合在无痕窗口或其他浏览器多开登录。
  3. **导入本机默认 `colab` CLI**：直接复用本机系统钥匙串中的默认账号。
  4. **扫描导入本机 ADC (`~/.config/colab-cli/adc-*.json`) / 导入 JSON 文件**：自动识别如 `colab2` 等副账号并共享其会话列表。

### 2. 实例创建与实时系统监控
- 支持查看全部账号下的活跃实例及孤儿 `[?]` 实例，一键开启 3s/5s/10s/20s 实时监控。
- 采集指标包含 GPU 利用率 / VRAM / 温度 / 功耗、CPU 利用率与 Load Average、系统 RAM、VM 网络吞吐、`/` `/content` `/content/drive/MyDrive` 空间与 Top 内存进程。
- 页面下方内置快捷远端命令执行器（支持 Bash 与 Python 模式）。

### 3. GPU 抢机轮询 (Sniper)
- 支持同时勾选多个账号组成**账号轮询池**（自动容灾切换）与**多机型优先级列表**（如 `H100 → G4 → A100 → L4`）。
- 自动分类后端报错（`CAPACITY_UNAVAILABLE` / `TOO_MANY_SESSIONS` / `NO_QUOTA` / `RATE_LIMIT` / `TIMEOUT`），触发限流时自动指数退避。
- 抢机成功后支持自动发送桌面通知，并按顺序自动触发 **Drive 挂载 → 开机命令 → 多端口 SSH 隧道**。

### 4. Google Drive 自动挂载与备份/恢复监控
- **自动挂载**：点击 **「自动授权并挂载 Drive」** 后自动打开浏览器；完成授权无需回到终端敲回车，后台每 2.5s 自动探测并续跑挂载（同时提供 **「我已完成授权，立即继续」** 手动兜底按钮）。
- **备份与恢复进度监控**：支持三种模式：
  - **增量目录同步**：比对文件大小与 mtime，跳过未变更文件，按 4 MB 分块写入并原子替换。
  - **`.tar.gz` 压缩归档**：单文件快照打包与解压，实时汇报字节进度。
  - **自定义脚本**：直接调用已有脚本（如 `backup_all.sh` / `restore_all.sh`）并流式回报日志状态。

### 5. SSH 多端口保活隧道
- **多端口单连接复用**：受限于 Colab 套餐通常仅允许单实例 1 条并发 SSH 连接，ColabPulse 自动将同一会话的所有 `-L` 端口映射复用到**单条压缩 SSH 隧道**中。
- **任意自定义端口**：在隧道编辑弹窗或卡片行内点击 **「+ 自定义端口」** 即可自由添加/修改/删除任意 `本机端口 → 远端端口`（预置 **ComfyUI `8188→8188`**、**Toonflow Web `13000→3000`**、**Toonflow MCP `10589→10588`**、JupyterLab、WebUI 等）。
- **断线保活**：自动管理专属 Ed25519 密钥，内置 `ServerAliveInterval` / `ServerAliveCountMax` 心跳、周期 TCP RTT 探活、断线指数退避重连，以及检测到 `HTTP 429` 僵死连接时自动附加 `--force` 清理远端旧 `sshd`。

### 6. 开/关机自定义命令与本机同步钩子
- 内置 4 套开箱即用预设模板（含 **ComfyUI + Toonflow 双端同步流**），支持**全局默认 + 分账号独立覆盖**。
- 支持配置 3 个可选**本机双端联动钩子**：
  1. **本机开机前置 (Push)**：开机时将本机工作区推送到 Google Drive。
  2. **停机前落盘核验 (Wait-Local)**：在 `colab stop` 前自动注入 `$COLAB_BACKUP_MARKER` 校验本机 Drive 桌面端确认收到落盘标记；配合 **「备份/校验失败时中止停机」** 开关彻底杜绝数据丢失。
  3. **停机后回拉 (Pull)**：释放云端计费后自动将最新产出拉回本机继续编辑。

### 7. 防内存泄露与资源诊断
- 底部状态栏与 **「设置 & 更新诊断」** 页面实时展示主进程 RSS 内存趋势曲线、活跃 Tokio 任务列表、托管子进程 PID 列表及环形缓冲区占用，支持一键 **「立即收缩缓存」**。

---

## 版本管理与自动更新

### 1. 应用内自动更新原理
ColabPulse 内置双模自动更新引擎（[updater.rs](./src-tauri/src/colab/updater.rs)）：
1. **签名自动更新（优先）**：启动时自动检查 `https://github.com/AmazingZ-sys/colab-pulse/releases/latest/download/latest.json`，验证 Ed25519/minisign 签名后在应用内流式下载（实时进度条）、清理后台隧道与子进程并自动安装重启。
2. **GitHub Releases 回退**：若某次 Release 未签名或开启了 Pre-release 通道，自动查询 GitHub Releases API，按当前操作系统与 CPU 架构推荐对应安装包一键下载。

### 2. 统一版本升级脚本
使用内置脚本一键同步更新 `package.json`、`src-tauri/tauri.conf.json`、`src-tauri/Cargo.toml` 与 `CHANGELOG.md`：

```bash
# 升级修订号 (1.0.0 -> 1.0.1)
pnpm version:bump patch

# 升级次版本号 (1.0.0 -> 1.1.0)
pnpm version:bump minor

# 升级主版本号 (1.0.0 -> 2.0.0)
pnpm version:bump major

# 或指定精确版本号
pnpm version:bump 1.2.0-beta.1
```

随后提交并推送主分支代码，再前往 GitHub 仓库的 **Releases → Draft a new release** 创建对应版本（例如 Tag `v1.0.1`）并点击 **Publish release**，即可自动触发 GitHub Actions 三端打包并将全部安装包上传到该 Release：

```bash
git add -A
git commit -m "chore(release): v1.0.1"
git push origin main
# 然后在 GitHub Releases 页面发布 v1.0.1（或使用 gh release create v1.0.1 --generate-notes）
```

### 3. 开启签名自动更新（GitHub Secrets 配置）
在仓库 **Settings → Secrets and variables → Actions** 中添加以下 Secrets：
- `TAURI_SIGNING_PRIVATE_KEY`：签发用的私钥内容（本机初始化已生成在 `~/.tauri/colab-pulse.key`，请妥善备份，切勿提交到仓库）。
- `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`：如私钥设置了密码则填入，无密码可留空。

> 即使尚未配置签名私钥，GitHub Actions 依然会正常完成 macOS / Windows / Linux 三端安装包打包并发布到 Releases。

---

## 本地开发与三端手动打包

### 开发环境前置
- Node.js 20+ 与 pnpm 10+
- Rust 1.77.2+（推荐最新 stable）
- Linux 额外依赖：`libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf libgtk-3-dev libssl-dev`

### 常用命令

```bash
# 安装前端依赖
pnpm install

# 检查本机开发与运行环境（Node / Rust / Colab CLI / OpenSSH）
pnpm check:env

# 启动桌面端热重载开发模式
pnpm tauri:dev

# 仅前端类型检查与打包
pnpm build

# 运行 Rust 后端单元测试
cd src-tauri && cargo test

# 本机打包对应平台安装包
pnpm tauri:build:mac    # macOS (.dmg + .app)
pnpm tauri:build:win    # Windows (.msi + NSIS .exe)
pnpm tauri:build:linux  # Linux (.deb + .rpm + .AppImage)
```

---

## GitHub Actions 三端自动打包

仓库已内置两条自动化工作流：

1. **[CI 检查工作流](.github/workflows/ci.yml)**：每次 push / PR 到 `main` 自动执行前端构建，并在 Ubuntu、Windows、macOS 三端运行 `cargo test`。
2. **[三端发布工作流](.github/workflows/release.yml)**：**仅在发布 GitHub Release（`release: published`）时触发**（日常 `git push` 代码或推送 tag 不会触发打包；另保留 `workflow_dispatch` 手动触发入口）。发布 Release 后自动并行构建全部三端（4 个目标）安装包并自动回传至该 Release：
   - **macOS Apple Silicon (`aarch64-apple-darwin`)**：`.dmg` + `.app`（+ 签名 `.app.tar.gz`）
   - **macOS Intel (`x86_64-apple-darwin`)**：`.dmg` + `.app`（+ 签名 `.app.tar.gz`）
   - **Windows x64 (`x86_64-pc-windows-msvc`)**：`.msi` + NSIS `-setup.exe`
   - **Linux x64 (`x86_64-unknown-linux-gnu`)**：`.deb` + `.rpm` + `.AppImage`
   - **自动更新索引**：配置签名私钥后自动合并生成 `latest.json` 上传至 Release。

---

## 常见问题排查

- **开启 Clash / FlClash TUN 模式后请求失败或超时**：在「设置 & 更新诊断」确认「生效代理」已识别到本地混合端口（如 `http://127.0.0.1:7890`），或手动切换为「自定义代理地址」。
- **点击 ComfyUI `http://127.0.0.1:8188` 返回 403 Forbidden**：ComfyUI 新版默认拒绝带 `Sec-Fetch-Site: cross-site` 的外链跳转；请点击端口卡片上的 **复制** 图标，在浏览器新标签页地址栏直接粘贴回车打开。
- **SSH 隧道报错 HTTP 429**：Colab 限制单实例并发 SSH 连接数，请确保只开启一条隧道复用所有端口，并勾选 **「遇到 HTTP 429 自动 `--force` 清理僵死 sshd」**。
- **本机无法安装 / 找不到 `colab` CLI**：在「设置 & 更新诊断」点击一键安装，或手动填写 `colab` 可执行文件绝对路径。

---

## License

MIT
