# Changelog

All notable changes to **ColabPulse** will be documented in this file.

## [Unreleased]

## [v1.0.10] - 2026-12-17

### Fixed & Improved
- **修复「ComfyUI + Toonflow」开机预设未自动拉取工作流模型的问题**：
  - 在 `COMFY_TOONFLOW_STARTUP_CMD` 的 `restore_all.sh` 分支中透传 `AUTO_PULL_WORKFLOW_MODELS=0` 并在执行完毕后显式调用 `/content/drive/MyDrive/ComfyUI_Storage/pull_workflow_models.py`，既保证开机自动并发拉取全部工作流模型，又避免与新版 `restore_all.sh` 重复预检。
- **优化关机钩子报错摘要与远端同步诊断**：
  - 新增 `summarize_hook_failure`，关机或本机落盘校验失败时仅提炼关键错误行，不再在提示横幅中堆叠大量轮询输出；同时补齐停机后本机回拉（`after_stop`）非零退出或异常的明确告警日志。
  - 远端 Drive 同步核验（`REMOTE_CHECK=WAIT_FILES`）补充缺失或字节数不一致的文件样本明细，便于定位同步卡顿文件。


## [v1.0.9] - 2026-12-16

### Improved
- **适配开机自动并发拉取全部 ComfyUI 工作流大模型**：
  - 将默认开/关机脚本超时从 `900s`（15 分钟）提升至 **`2400s`（40 分钟）**，完整覆盖冷启动部署 ComfyUI + Toonflow 与多文件并发拉取 ~180 GB 工作流权重，避免大权重下载中途超时中断。
  - 将单任务实时日志缓冲区由 `160` 行有界扩展至 `320` 行，完整呈现所有模型的并发下载进度、速率与完成摘要，同时在实时日志抽屉中高亮 `WORKFLOW_MODELS_ALL_READY` 与 `[OK ...]` 完成行。
  - 同步更新内置「ComfyUI + Toonflow」和「纯 ComfyUI」开机预设，在 `restore_comfyui.sh` 路径下同样自动检测并执行 `/content/drive/MyDrive/ComfyUI_Storage/pull_workflow_models.py`。


## [v1.0.8] - 2026-12-16

### Fixed & Improved
- **彻底修复抢机/开机停在第 2 步「挂载 Drive」卡住、未弹浏览器及手动授权后开机日志不继续的问题**：
  - **Drive 自动挂载容错重试与冷启动看门狗**：支持最多 3 次自动重试与 55 秒冷启动卡死看门狗，自动恢复新 VM 刚分配时的 WebSocket 10s 连接超时；授权后若遇瞬时 `ValueError: mount failed`，自动等待 4 秒复检并在必要时免弹窗补挂。
  - **1.2 秒原生浏览器弹窗兜底 + 桌面通知**：修复 `colab drivemount` 提示行缺少换行符导致兜底打开浏览器逻辑无法触发的 Bug，捕获 OAuth URL 后 1.2 秒内由 Tauri 主进程可靠唤起默认浏览器。
  - **开机第 2 步动态无缝接管 + 每 14 秒 VM 实测兜底**：发起新挂载前先清理同会话旧活跃记录与子进程树（杜绝僵尸 `Starting` 记录）；`wait_for_drive_mount_ready` 动态跟踪同会话最新挂载任务并周期性实测 `/content/drive/MyDrive`，无论通过自动挂载还是手动点按钮授权，挂载就绪后都会立即自动推进到第 3/4 步；同时修复 `find_active_drive_mount_id` 不再翻出已被覆盖的旧记录，彻底解决手动「试跑开机脚本」也会卡在挂载的问题。
  - **抢机/新建后置错峰 & 强制关机打断联动**：抢机成功后预留 2 秒网关预热再启动 Drive 挂载，SSH 隧道错峰延迟 3~4 秒启动；抢机后与手动试跑开机任务均纳入 `startup:<acc>::<sess>` 取消托管，随时可被强制关机中断。
  - **开机日志抽屉体验升级**：处于「2/4 挂载 Drive」阶段时实时输出挂载进展，并内嵌「打开浏览器授权页」「我已完成授权，立即继续」「重新发起挂载」快捷按钮；抢机进入后处理阶段立即刷新实例列表。


## [v1.0.7] - 2026-12-16

### Fixed & Improved
- **修复抢机轮询无卡时误报 `TIMEOUT` 且轮询变慢的问题**：
  - 抢机调用 `colab new` 时自动注入 `COLAB_CLI_ASSIGN_RETRIES=0` 与 `COLAB_CLI_REQUEST_TIMEOUT=60`（单次超时放宽至 95 秒），关闭底层 CLI 自带的长达 190 秒的内部 3 次重试，改由 ColabPulse 统一控制多机型/多账号瀑布流轮转：Google 返回 HTTP 503 无库存时约 30 秒即可精准识别为 `CAPACITY_UNAVAILABLE（当前目标 GPU 暂无空闲库存）` 并立即切换下一个机型/账号，效率翻倍。
  - 增加超时兜底核验：若真遇极端超时，自动查询 `colab sessions` 防止漏掉刚刚分配成功的机器造成云端孤儿扣费。
  - 同步优化手动「新建机器实例」（`COLAB_CLI_ASSIGN_RETRIES=1`、超时 120 秒）。


## [v1.0.6] - 2026-12-16

### Added & Fixed
- **新增「强制关机」并支持随时打断卡住的优雅关机**：
  - 在「实例 & 监控」工具栏与实时脚本日志弹窗顶部新增独立「强制关机 / 打断并强制关机」按钮，即使优雅关机正卡在远端备份或本机同步校验中也可一键打断，立即取消关联开机/关机/挂载/监控任务与 SSH 隧道并直调 `colab stop` 停机止损。
  - 将优雅关机任务纳入 `TaskRegistry` 可取消托管，中断时自动清理状态与子进程树。
- **修复 Google Drive 浏览器确认授权后不自动继续挂载的问题（支持全部账号类型）**：
  - `mint_access_token` 补齐默认系统 `colab` CLI OAuth2 账号支持（通过 `colab_cli` 所属 Python 环境从系统钥匙串自动获取并刷新 Access Token，跨 macOS / Windows / Linux 通用），此前仅对独立 ADC JSON 账号生效导致主号自动探测静默退出。
  - 新增 `resolve_session_endpoint` 兜底解析（本地 `sessions.json` 缺失时自动回退查询 `colab sessions`），将探测间隔优化至 2 秒并在日志清晰展示探测状态，点击浏览器允许后 1~2 秒内自动发送确认信号续跑挂载，无需再手动点确认按钮。


## [v1.0.5] - 2026-12-16

### Fixed & Improved
- **远端开/关机脚本升级为「VM 脱离内核后台运行 + 增量日志轮询流式回传」**：
  - 彻底解决新机器冷启动（ComfyUI 安装 + 约 400MB DriveFS Toonflow 工作区同步，耗时 5~7 分钟）触发单条 `colab exec` 320 秒超时误报卡住的问题。
  - 脚本在 Colab VM 独立会话中运行并将日志写入临时文件，后端每 2 秒通过短连接按字节偏移量增量拉取新行并实时流式展示，单次代理/网络闪断自动断点续传，且绝不会因后台守护进程继承管道 FD 卡死。
- **放宽开/关机脚本默认超时**：默认 `lifecycleTimeoutSec` 提升至 `900` 秒（15 分钟），支持最高配置至 `3600` 秒（1 小时）。


## [v1.0.4] - 2026-12-16

### Fixed
- **修复「开启实时监控」与旁边「单次采样刷新按钮」闪退**：将 `start_monitor` / `start_session_monitor` 修复为 `async fn` 在 Tokio runtime 内安全调度（消除主线程调 `tokio::spawn` 引发的 `SIGABRT` 闪退），启动时即时推送 UI 状态；重构 `probe_monitor_once` 直接写入监控缓存并推送前端，不再冗余启动连续轮询。
- **修复异常退出/闪退后 SSH 隧道状态丢失与端口占用报错**：
  - 应用启动时自动扫描本机由 ColabPulse 创建的残留 SSH 隧道（精准识别 `colabpulse_ed25519` + `root@colab-runtime`，绝不误伤用户自有 SSH）：若残留隧道依然健康连通，则**自动接管保活**并在界面恢复「已连接 · 保活中」与 PID，支持随时手动停止或断线自动重连；若已失效则自动清理释放端口。
  - 点击「启动保活」遇到端口被旧 ColabPulse 进程占用时，自动清理旧进程并重建，不再卡死在「端口已被占用」报错；点击「停止隧道」同步清理对应端口的所有残留托管 SSH 进程。

### Added
- **开机 / 关机脚本实时流式日志窗口**：
  - 后端新增实时流式命令输出通道，开机（1.本机 Push → 2.挂载 Drive → 3.远端同步校验 → 4.远端开机脚本）与优雅关机（1.远端备份 → 2.本机落盘校验 → 3.停止 VM → 4.回拉本机）全链路逐行实时流式输出。
  - 新增可视化日志弹窗（自动在脚本启动时弹出，支持最小化到底部状态栏脉冲入口及实例页横幅随时再次打开、切换历史执行记录、关键字高亮与一键复制日志）。


## [v1.0.3] - 2026-12-15

### Fixed & Improved
- **真正实现 `waitDriveBeforeStartup` 开机等待 Google Drive 挂载**：无论通过「新建机器实例」、还是「抢机轮询」抢到 GPU、或手动试跑开机命令，后端都会等待 `/content/drive/MyDrive` 完成挂载后再执行远端开机恢复脚本（不再因尚未完成浏览器 Drive 授权而被直接跳过）。同时将后台开机同步任务纳入 `TaskRegistry` 托管，关机或退出时自动取消回收，防泄露。
- **内置多账号 `SYNC_MARKER` 远端 DriveFS 落盘校验（完美支持主/副号共享文件夹快捷方式）**：
  - 开机前置命令（如 `sync_toonflow_drive.sh push`）会在等待浏览器 Drive 授权期间**先行执行**，让本机 Google Drive 桌面端并行上传，最大限度缩短等待时间；
  - 后端自动捕获输出中的 `SYNC_MARKER=...`，并在挂载就绪后使用**当前开机账号的隔离凭据**轮询远端 VM 的 `/content/drive/MyDrive/Toonflow_Storage/.sync_meta.json`（自动 `realpath` 解析共享快捷方式与 `followlinks=True` 遍历），确认最新标记与文件字节数全部落盘后，再执行 `restore_all.sh`。
- **界面优化**：在「开/关机命令」页面暴露「等待 Drive 挂载完成后再开机恢复」开关与 `SYNC_MARKER` 多账号同步说明。


## [v1.0.2] - 2026-12-15

### Improved
- **启动加载体验与骨架屏优化**：拆分应用启动初始化流程，优先毫秒级加载本地托管账号与配置，将耗时的 `colab CLI` 与网络代理检测、远端活跃实例拉取改为独立异步任务，彻底消除冷启动时先闪现「尚未添加账号」再突然刷出的突兀体验。
- **全页面平滑 Loading 状态**：为「多账号控制」新增 KPI 与账号卡片加载骨架屏、为「实例 & 监控」「SSH 隧道保活」新增同步 Loading 提示，并为侧边栏及设置页的 `colab CLI` / 网络代理状态补充「检测中...」过渡态（避免初始化完成前误显示红字「未安装」）。


## [v1.0.1] - 2026-12-15

### Changed
- 开启 GitHub Release 自动触发三端打包（macOS Apple Silicon & Intel、Windows MSI/NSIS、Linux DEB/RPM/AppImage）。
- 启用 Tauri 签名自动更新与 `latest.json` 生成，支持从 `v1.0.0` 一键应用内自动下载校验并重启升级至 `v1.0.1`。
- 版本管理脚本 `pnpm version:bump` 支持自动同步 `src-tauri/Cargo.lock`。


## [v1.0.0] - 2026-12-15

### Added
- **底层 Google Colab CLI 驱动**：跨平台自动发现 `colab` / `ssh` 可执行文件、一键安装/升级 CLI、自动探测系统及本地代理并注入 `NO_PROXY` 回环绕过。
- **多账号独立控制**：支持 OAuth2 浏览器一键回调登录、远程授权码粘贴、一键导入本机默认 `colab` CLI 账号、导入 ADC JSON 与自动扫描 `~/.config/colab-cli/adc-*.json` 副账号，凭据按 `0600` 权限完全隔离。
- **抢机器轮询引擎 (GPU Sniper)**：支持多账号池容灾轮询与多机型优先级阶梯（`H100 / G4 / A100 / L4 / T4 / TPU v6e1 / v5e1 / CPU` + `--high-mem`），抢到后可自动联动 Drive 挂载、开机命令与 SSH 隧道。
- **Google Drive 自动挂载**：底层调用 `colab drivemount`（Unix 自动 `setsid` 脱离 TTY），自动打开浏览器授权并后台轮询 `credentials-propagation?dryrun=true`，授权完成自动续跑完成挂载。
- **Google Drive 备份与恢复进度监控**：VM 侧独立守护进程脱离内核执行，支持增量同步、`.tar.gz` 压缩快照与自定义脚本，实时展示百分比、字节数、文件数、实时速率曲线（MB/s）与 ETA。
- **开机 / 关机自定义终端命令（含本机双端同步钩子）**：支持远端 VM 开/关机脚本 + 本机前置推送 / 停机前落盘核验（`$COLAB_BACKUP_MARKER`）/ 停机后回拉同步，内置 ComfyUI + Toonflow 双端同步流与多套默认预设。
- **Colab 实例实时系统监控**：实时采集 GPU 算力 / 显存 / 温度 / 功耗、CPU / Load、RAM、网络吞吐、磁盘与 Drive 空间及 Top 内存进程。
- **SSH 多端口保活隧道**：单条压缩 SSH 隧道复用任意自定义端口（预置 ComfyUI `8188`、Toonflow Web `13000→3000`、Toonflow MCP `10589→10588`），支持行内随时增删端口、心跳保活、断线退避重连及 HTTP 429 自动 `--force` 恢复。
- **版本管理与自动更新**：集成 Tauri v2 签名自动更新（`tauri-plugin-updater` + `latest.json`）与 GitHub Releases 自动回退检查，内置统一版本升级脚本 `pnpm version:bump`。
- **防内存泄露架构与诊断面板**：固定容量 `BoundedRing` 环形缓冲区、`TaskRegistry` 取消令牌托管、进程组树回收、实时 RSS 内存与子进程监控。
