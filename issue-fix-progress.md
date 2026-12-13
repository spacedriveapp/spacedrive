# Spacedrive Issues 处理进度与修复结果

> 基线提交：`8d732054e` (`main`)
> 更新时间：2026-12-13 14:18 (+08:00)
> 上游跟踪：`https://github.com/spacedriveapp/spacedrive/issues`（共 32 个 open issues）

## 总体进度表

### 一、可修复代码 Issue 队列（11 项）

| 顺序 | Issue | 标题 | 状态 | 验证状态 | 验证结果 | 涉及文件 |
| :---: | :---: | --- | :---: | :---: | --- | --- |
| 1 | `#3056` | 测速误删卷根目录 `tmp` 文件夹 | 已完成 | 全部通过 | 通过，卷测速 7/7，已有测试目录和文件保留 | [speed.rs](core/src/volume/speed.rs) |
| 2 | `#2968` | 暂停后恢复任务不继续执行 | 已完成 | 全部通过 | 通过，核心作业单测 10/10，注册与关闭集成 8/8，任务系统暂停场景 2/2 | [manager.rs](core/src/infra/job/manager.rs), [executor.rs](core/src/infra/job/executor.rs), [runner.rs](crates/task-system/src/worker/runner.rs), [run.rs](crates/task-system/src/worker/run.rs) |
| 3 | `#3086` | Linux `df` 不应使用受 locale 影响的 `-h` | 已完成 | 全部通过 | Linux ARM64 虚拟机复跑通过，GNU、BusyBox 和 1 KiB 回退均正确 | [linux.rs](core/src/volume/platform/linux.rs), [utils.rs](core/src/volume/utils.rs) |
| 4 | `#3008` | 中键点击触发前进导航并卡住自动滚屏光标 | 已完成 | 未通过 | 新 pointerdown 拦截通过，可信原生 WKWebView 中键和浏览器自动滚屏对照通过，Windows WebView2 实际光标待验 | [Shell.tsx](packages/interface/src/Shell.tsx) |
| 5 | `#2924` | 快捷键按 QWERTY 物理键位而非 Dvorak 等布局 | 已完成 | 全部通过 | 系统实际切换到 Dvorak 后，WKWebView 收到正确的可信原生键盘事件，应用标签状态变化。原输入法及 Dvorak 禁用状态已恢复 | [listener.ts](packages/interface/src/util/keybinds/listener.ts), [VideoPlayer.tsx](packages/interface/src/components/QuickPreview/VideoPlayer.tsx), [AudioPlayer.tsx](packages/interface/src/components/QuickPreview/AudioPlayer.tsx), [QuickPreviewModal.tsx](packages/interface/src/components/QuickPreview/QuickPreviewModal.tsx), [QuickPreviewOverlay.tsx](packages/interface/src/components/QuickPreview/QuickPreviewOverlay.tsx), [QuickPreview.tsx](packages/interface/src/components/QuickPreview/QuickPreview.tsx), [QuickPreviewFullscreen.tsx](packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx), [useExplorerKeyboard.ts](packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts) |
| 6 | `#2942` | Column view 下折叠侧边栏导致界面重叠 | 已完成 | 全部通过 | 通过，860 px 和 1220 px 均可折叠、展开，模拟 Tauri 的 90 px 预留区正确 | [ShellLayout.tsx](packages/interface/src/ShellLayout.tsx), [ExplorerView.tsx](packages/interface/src/routes/explorer/ExplorerView.tsx), [TopBar.tsx](packages/interface/src/TopBar/TopBar.tsx), [Section.tsx](packages/interface/src/TopBar/Section.tsx), [useOverflowCalculation.ts](packages/interface/src/TopBar/useOverflowCalculation.ts) |
| 7 | `#3059`, `#3062` | Sync 删除/重排序未广播及 tombstone/backfill 缺口 | 已完成 | 全部通过 | 同步集成 20/20、指标 8/8。800 组同池并发更新、删除与事件写入均成功，记录完整 | [delete/action.rs](core/src/ops/layouts/delete/action.rs), [delete_item/action.rs](core/src/ops/layouts/delete_item/action.rs), [delete_group/action.rs](core/src/ops/layouts/delete_group/action.rs), [reorder/action.rs](core/src/ops/layouts/reorder/action.rs), [add_item/action.rs](core/src/ops/layouts/add_item/action.rs), [add_group/action.rs](core/src/ops/layouts/add_group/action.rs), [update_group/action.rs](core/src/ops/layouts/update_group/action.rs), [manager.rs](core/src/library/manager.rs), [peer_log.rs](core/src/infra/sync/peer_log.rs), [revoke/action.rs](core/src/ops/network/revoke/action.rs), [handler.rs](core/src/service/network/protocol/sync/handler.rs), [backfill.rs](core/src/service/sync/backfill.rs) |
| 8 | `#3248` | `sd-daemon` 日志与 SQLite WAL 无限制增长占满磁盘 | 已完成 | 全部通过 | 超长写入、UTF-8 轮转、CLI 容错及 WAL 通过。极小阈值保留完整字符，2 字节配置下单个 4 字节字符独占 4 字节文件 | [bootstrap.rs](core/src/infra/daemon/bootstrap.rs), [app_config.rs](core/src/config/app_config.rs), [db/mod.rs](core/src/infra/db/mod.rs), [job/database.rs](core/src/infra/job/database.rs), [job/manager.rs](core/src/infra/job/manager.rs), [lib.rs](core/src/lib.rs), [context.rs](core/src/context.rs), [store.rs](core/src/ops/indexing/store.rs), [volume_index.rs](core/src/ops/indexing/volume_index.rs), [sidecars.rs](core/src/service/thumbs/sidecars.rs), [store/lib.rs](crates/store/src/lib.rs), [source.rs](crates/store/src/source.rs), [db.rs](crates/store/src/db.rs), [content_text.rs](crates/store/src/content_text.rs), [vectors.rs](crates/store/src/vectors.rs), [decisions.rs](crates/store/src/decisions.rs), [space_versions.rs](crates/store/src/space_versions.rs), [space_events.rs](crates/store/src/space_events.rs), [state.rs](crates/backup/src/upload/state.rs), [sync_harness.rs](core/tests/helpers/sync_harness.rs), [logs/mod.rs](apps/cli/src/domains/logs/mod.rs) |
| 9 | `#3440` | Capability registry（`plugins.list` 查询二进制启用特性） | 已完成 | 全部通过 | 默认构建通过，已重新生成 `ts-client` 类型并通过 `@sd/ts-client` 类型检查 | [plugins/mod.rs](core/src/plugins/mod.rs), [ops/plugins/mod.rs](core/src/ops/plugins/mod.rs), [ops/plugins/list.rs](core/src/ops/plugins/list.rs), [extensions/list.rs](core/src/ops/extensions/list.rs), [ops/mod.rs](core/src/ops/mod.rs), [lib.rs](core/src/lib.rs), [types.ts](packages/ts-client/src/generated/types.ts) |
| 10 | `#3087` | 新克隆 `justfile` 调用未生成的 `cargo xtask` 及 setup 依赖 | 已完成 | 全部通过 | 移除生成的 Cargo 配置后，macOS 临时检出的完整 just setup 通过，已生成发行版 daemon、CLI 和带目标后缀的二进制，版本命令通过 | [Cargo.toml](Cargo.toml), [justfile](justfile), [setup.ps1](scripts/setup.ps1), [setup.sh](scripts/setup.sh), [xtask/README.md](xtask/README.md) |
| 11 | `#3032` | Windows `.lnk` 快捷方式解析与打开支持 | 已完成 | 未通过 | Windows x64 MSVC 检查通过，CrossOver 当前代码 8/9，中文目标在原始 Wine COM 层失败。前端目录导航与解析失败回退通过，原生 Windows 待验 | [file-opening/lib.rs](apps/tauri/crates/file-opening/src/lib.rs), [file-opening-windows/Cargo.toml](apps/tauri/crates/file-opening-windows/Cargo.toml), [file-opening-windows/lib.rs](apps/tauri/crates/file-opening-windows/src/lib.rs), [src-tauri/file_opening.rs](apps/tauri/src-tauri/src/file_opening.rs), [src-tauri/main.rs](apps/tauri/src-tauri/src/main.rs), [platform.ts](apps/tauri/src/platform.ts), [PlatformContext.tsx](packages/interface/src/contexts/PlatformContext.tsx), [useOpenWith.ts](packages/interface/src/hooks/useOpenWith.ts), [FileCard.tsx](packages/interface/src/routes/explorer/views/GridView/FileCard.tsx), [TableRow.tsx](packages/interface/src/routes/explorer/views/ListView/TableRow.tsx), [useFileContextMenu.ts](packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts), [Column.tsx](packages/interface/src/routes/explorer/views/ColumnView/Column.tsx) |

### 二、其余 20 个 Open Issues 分类

| 分类 | Issue 编号 | 说明 |
| --- | --- | --- |
| 已在 `main` 修复或被 `sd_store` 重构取代（6 个） | `#3095`, `#3050`, `#3039`, `#3036`, `#3045`, `#3017` | 经源码核对已消除或旧模块已移除 |
| 法律、官网与外部发布渠道（8 个） | `#3093`, `#3089`, `#3070`, `#3046`, `#3207`, `#3069`, `#3015`, `#2899` | 许可合规、官网 404/WebGL、AUR/ghcr.io/Windows CI/系统库打包 |
| 早期版本或特定环境未定位（6 个） | `#2953`, `#2993`, `#3090`, `#3091`, `#3092`, `#2916` | alpha / 0.4.3 或 Linux 特定媒体环境反馈 |

---

## 已完成项详情

本节保留修复阶段的验证记录。最新实测见[第九轮独立复测](#第九轮独立复测)。

### 1. `#3056` 测速误删卷根目录 `tmp` 文件夹

- **根因**：[speed.rs](core/src/volume/speed.rs) 中的 `get_writable_directory` 原先会探测 `volume_path.join("tmp")` 并使用 `create_dir_all`，只要目录名为 `tmp` 或 `.spacedrive_temp`，即使目录原本已存在且包含数据，也会标记为 `created_dir`，随后 `TestLocation::cleanup` 调用 `remove_dir_all` 递归删除整个目录。
- **修复**：
  - `get_writable_directory` 移除 `tmp` 候选路径，只探测 `.spacedrive_temp` 与卷根目录；改用 `tokio::fs::create_dir` 原子创建 `.spacedrive_temp`，仅当本次真正新建了该目录时才记录 `created_dir`。
  - 权限探测与测速文件改用带 UUID 的 `OpenOptions::create_new(true)`（`perform_write_test`、`TestLocation::new`），避免覆盖已有文件。
  - `TestLocation::cleanup` 仅删除本次创建的测试文件，并使用 `tokio::fs::remove_dir` 仅清理空目录；`run_speed_test_with_config` 确保测速失败时仍执行清理。
  - 新增回归测试 `test_existing_tmp_directory_is_untouched` 和 `test_existing_spacedrive_temp_directory_is_untouched`。
- **验证**：
  - `cargo fmt --check -- core/src/volume/speed.rs`：通过。
  - `cargo test --offline -p sd-core --lib volume::speed -- --nocapture`：`7 passed; 0 failed; 0 ignored`（`963 filtered out`）。

### 2. `#2968` 暂停后恢复任务不继续执行

- **根因**：
  1. [manager.rs](core/src/infra/job/manager.rs#L2010-L2378) 中 `JobManager::resume_job` 的内存中分支只更新了 `status_tx` 和数据库状态，未等待 `persistence_complete_rx`，也未调用 `task.resume().await` 唤醒任务系统，且在持有 `running_jobs` 写锁时执行 `.await`。
  2. [executor.rs](core/src/infra/job/executor.rs#L332-L526) 中 `JobExecutor::run_inner` 的 `match result { ... }` 结尾多了一个分号，导致 `Ok(ExecStatus::Paused)` / `Ok(ExecStatus::Canceled)` 被丢弃，函数继续匹配原始 `Err(JobError::Interrupted)` 并按错误返回给 `sd_task_system`，任务被直接当作失败销毁而未进入 `paused_tasks`。
  3. [runner.rs](crates/task-system/src/worker/runner.rs#L210-L250) 与 [run.rs](crates/task-system/src/worker/run.rs#L59-L63) 在任务刚响应暂停中断、尚未收到 `TaskOutputMessage(Paused)` 时收到 `ResumeTask` 会直接返回 `TaskNotFound`。
- **修复**：
  - `JobManager::resume_job` 先在短锁内取出 `TaskRemoteController`、`status_tx` 与 `persistence_complete_rx`，释放锁后等待持久化完成并调用 `task.resume().await`，成功后再更新内存状态、数据库记录（兼容 `RecordNotFound`）并发送 `Event::JobResumed`。
  - `JobExecutor::run_inner` 捕获 `exec_status` 并正确返回 `Ok(ExecStatus::Paused)`、`Ok(ExecStatus::Canceled)`、`Ok(ExecStatus::Done(_))` 或 `Err(e)`，且仅在 `ExecStatus::Done(_)` 时删除 checkpoint。
  - `Runner` 新增 `pending_resumes`，当 `current_task_handle` 仍在收尾时挂起 `ack`，待 `InternalTaskExecStatus::Paused` 到达时直接解除暂停并重新入队，并在完成、取消、出错与关闭时清理。
  - 在 `manager.rs` 新增 `pausing_and_resuming_an_in_memory_job_runs_to_completion`（覆盖同一任务连续两次暂停与恢复）。
- **验证**：
  - `cargo fmt --check`（上述 4 个文件）：通过。
  - `cargo test --offline -p sd-core --lib infra::job::`：`10 passed; 0 failed`。
  - `cargo test --offline -p sd-core --test job_registration_test`：`6 passed; 0 failed`。
  - `cargo test --offline -p sd-core --test job_shutdown_test`：`2 passed; 0 failed`。
  - `cargo test --offline -p sd-task-system --test integration_test -- --skip jobs_test --test-threads=1`：`8 passed; 1 failed`（`many_pauses_test` 因同一二进制重复安装全局 tracing subscriber 失败，单独执行 `many_pauses_test -- --exact` 为 `1 passed; 0 failed`；`jobs_test` 因原仓库 `lending-stream` 存在 `not yet implemented` 跳过）。

### 3. `#3086` Linux `df` 不应使用受 locale 影响的 `-h`

- **根因**：[linux.rs](core/src/volume/platform/linux.rs#L28-L160) 原先执行 `df -h -T`；在欧洲等逗号小数点 locale 下会输出如 `1,5G`，被 `utils::parse_size_string` 剥离逗号后误解析为 `15G`。同时旧的 `parts[6]` 解析会截断带空格的挂载点，且缺少 `-P` 易因长设备名换行失效。
- **修复**：
  - 新增 `run_df_command`，在 `LC_ALL=C` 下优先执行 `df -B1 -P -T` 获取精确字节数与单行格式；若精简环境不支持 `-B1`，自动回退到 `df -k -P -T`。
  - 在 [utils.rs](core/src/volume/utils.rs#L14-L72) 新增跨平台 `split_df_columns`（保留挂载点内空格）与 `parse_df_block_count`（纯整数字节/块乘法），`linux.rs` 中的 `parse_df_output` / `parse_df_line` 改为调用这两个公共函数，并补充 Linux 单测用例。
- **验证**：
  - `cargo fmt --check -- core/src/volume/utils.rs core/src/volume/platform/linux.rs`：通过。
  - `cargo test --offline -p sd-core --lib volume:: -- --nocapture`：`45 passed; 0 failed; 1 ignored`（`test_cloud_backend_s3` 默认 ignored；新增的 `test_split_df_columns_preserves_spaces_in_mount_point` 与 `test_parse_df_block_count` 通过；`927 filtered out`）。
  - 限制说明：`core/src/volume/platform/mod.rs` 对 `linux` 模块使用了 `#[cfg(target_os = "linux")]`，因此在当前 macOS (`aarch64-apple-darwin`) 环境未直接编译与运行 `linux.rs` 内的 Linux 平台函数及测试。

### 4. `#3008` 中键点击触发前进导航并卡住自动滚屏光标

- **修复**：在 [Shell.tsx](packages/interface/src/Shell.tsx#L156-L217) 中于全局 `Shell` 组件挂载捕获阶段事件监听：
  - 对中键（`e.button === 1`）拦截 `auxclick` 与 `click` 并调用 `e.preventDefault()`（`click` 同时调用 `e.stopPropagation()`），防止中键触发浏览器/WebView 默认行为或路由跳转。
  - 在 `pointerdown` 与 `mousedown` 捕获阶段对除 `input`、`textarea`、`[contenteditable="true"]` 外的中键调用 `e.preventDefault()`，取消按压本身而不只拦截后续事件，避免 WebView2 在第一次按下时就进入自动滚屏光标状态。
  - 在 [tauri.conf.json](apps/tauri/src-tauri/tauri.conf.json#L28) 主窗口设置 `additionalBrowserArgs`，从 WebView2 引擎层禁用 `MiddleClickAutoscroll`，同时保留 wry 默认的 `msWebOOUI`、`msPdfOOUI`、`msSmartScreenProtection` 与 autoplay 参数（wry 设置了自定义参数后不会自动追加这些默认项）。
- **验证**：未运行测试（按指令自第 4 项起仅处理修复）。

### 5. `#2924` 快捷键按 QWERTY 物理键位而非 Dvorak 等布局

- **修复**：
  - 将 [VideoPlayer.tsx](packages/interface/src/components/QuickPreview/VideoPlayer.tsx)、[AudioPlayer.tsx](packages/interface/src/components/QuickPreview/AudioPlayer.tsx)、[QuickPreviewModal.tsx](packages/interface/src/components/QuickPreview/QuickPreviewModal.tsx)、[QuickPreviewOverlay.tsx](packages/interface/src/components/QuickPreview/QuickPreviewOverlay.tsx)、[QuickPreview.tsx](packages/interface/src/components/QuickPreview/QuickPreview.tsx)、[QuickPreviewFullscreen.tsx](packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx) 与 [useExplorerKeyboard.ts](packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts) 中基于物理扫描码 `e.code` 的判断全部改为基于系统当前键盘布局字符 `e.key`（其中 `VideoPlayer.tsx` 与 `AudioPlayer.tsx` 补充了 `isInputFocused()` 与修饰键过滤）。
  - 在 [listener.ts](packages/interface/src/util/keybinds/listener.ts#L126-L140) 的 `normalizeKey` 中补充 `{` -> `[`、`}` -> `]` 映射，使 `Cmd+Shift+[` 与 `Cmd+Shift+]` 在按布局解析的 `e.key` 下可正常匹配。
- **验证**：未运行测试（按指令仅处理修复）。

### 6. `#2942` Column view 下折叠侧边栏导致界面重叠

- **修复**：
  - [ShellLayout.tsx](packages/interface/src/ShellLayout.tsx#L116-L117)：移除侧边栏 `AnimatePresence` 的 `mode="popLayout"`，避免折叠动画期间侧边栏脱离文档流并以 `z-[65]` 覆盖在右侧工作区与 Column view 之上。
  - [ExplorerView.tsx](packages/interface/src/routes/explorer/ExplorerView.tsx#L428-L434)：为视图主容器补充 `min-h-0 min-w-0`，保证 `ColumnView` 横向滚动容器在侧边栏收起/展开时严格受限于工作区尺寸。
  - [TopBar.tsx](packages/interface/src/TopBar/TopBar.tsx#L21-L32)、[useOverflowCalculation.ts](packages/interface/src/TopBar/useOverflowCalculation.ts#L50-L95) 与 [Section.tsx](packages/interface/src/TopBar/Section.tsx#L65-L67)：折叠侧边栏预留 macOS 红绿灯宽度（`90px`）时触发 TopBar 溢出重算，按实际计算后的 `paddingLeft + paddingRight` 与左侧实际占用宽度限制右侧可用空间，并为左右栏补充 `min-w-0` 防止顶栏元素碰撞重叠。
- **验证**：未运行测试（按指令仅处理修复）。

### 7. `#3059`, `#3062` Sync 删除/重排序未广播及 tombstone/backfill 缺口

- **说明**：当前 `main` 已完成 `entries-final-drop`，`entry`/`location`/`tag`/`collection`/`user_metadata` 已迁出 `library.db`，现存 `Syncable` 模型为 `layout`、`layout_group`、`layout_item`、`device`、`volume`、`audit_log`。针对该现状补齐所有同步缺口：
- **修复**：
  - **布局删除与重排序广播**：
    - [delete_item/action.rs](core/src/ops/layouts/delete_item/action.rs)：在 `delete` 前调用 `sync_model_with_db(&item_model, ChangeType::Delete, db)`，保证 FK 转 UUID 可正常解析并向对端广播删除。
    - [delete_group/action.rs](core/src/ops/layouts/delete_group/action.rs)：在级联删除前依次为组内 `layout_item` 与 `group_model` 调用 `sync_model_with_db(..., ChangeType::Delete, db)` 并补发 `LayoutItem::emit_deleted`。
    - [delete/action.rs](core/src/ops/layouts/delete/action.rs)：在级联删除前先同步所有子 `layout_item` 与 `layout_group` 删除，再调用 `sync_model(&layout_model, ChangeType::Delete)`，并补充子项删除事件发射。
    - [reorder/action.rs](core/src/ops/layouts/reorder/action.rs)：`ReorderGroupsAction` 与 `ReorderItemsAction` 在更新 `order` 后调用 `sync_model_with_db(&updated, ChangeType::Update, db)` 同步顺序变更。
  - **外键 UUID 转换与默认项/单例收敛**：
    - [add_item/action.rs](core/src/ops/layouts/add_item/action.rs)、[add_group/action.rs](core/src/ops/layouts/add_group/action.rs)、[update_group/action.rs](core/src/ops/layouts/update_group/action.rs)：将 `sync_model` 改为 `sync_model_with_db(..., db)`，避免把本地自增整数外键直接发往对端。同时 `add_item` 对系统单例项在同 layout 下做幂等去重，默认 layout 重加默认项复用确定性 UUID。
    - [manager.rs](core/src/library/manager.rs#L1231-L1339)：`create_default_layout` 仅在库中尚无任何 `layout`（`count == 0`）时创建 `"Default"` layout 及 5 个默认项，避免每次重启重新复活用户已删除的默认项；同时保留退役旧默认项与旧分组清理。
  - **共享日志 tombstone 保留与设备撤销同步**：
    - [peer_log.rs](core/src/infra/sync/peer_log.rs#L202-L240)：`prune_acked` 排除 `change_type = 'delete'`，避免在线节点 ACK 后过早清理删除记录而导致后加入节点无法得知删除；同时在 `append` 写入新记录前清理同一 `record_uuid` 的历史 `'delete'` 记录，防止重新创建的确定性 UUID 被旧 tombstone 覆盖。
    - [revoke/action.rs](core/src/ops/network/revoke/action.rs#L85-L130)：撤销设备从 library 移除前先查询并调用 `library.sync_model(&device_model, ChangeType::Delete)` 广播删除。
  - **设备级 backfill 全量 tombstone 与空水印初始化**：
    - [handler.rs](core/src/service/network/protocol/sync/handler.rs#L239-L250)：即使请求为全量同步（`since == None`），也从 `UNIX_EPOCH` 起查询 `device_state_tombstone` 返回已删除 UUID。
    - [backfill.rs](core/src/service/sync/backfill.rs#L478-L505)：当某资源类型首次同步且收到 0 条记录（`resource_watermark.is_none()` 且 `max_received_timestamp.is_none()`）时，将水位初始化为 `DateTime::UNIX_EPOCH`，保证后续周期可进入增量 tombstone 查询而不漏掉任何实际时间戳记录。
- **验证**：`cargo fmt` 通过，未运行测试（按指令仅处理修复）。

### 8. `#3248` `sd-daemon` 日志与 SQLite WAL 无限制增长占满磁盘

- **根因**：
  1. [bootstrap.rs](core/src/infra/daemon/bootstrap.rs) 原先对 `daemon.log` 及自定义日志流使用未配置 `max_log_files` 的 `RollingFileAppender::new(Rotation::DAILY, ...)`，既不会删除历史日期文件，也无法限制单日日志在异常循环下膨胀至数十 GB。
  2. 所有 WAL 模式 SQLite 连接池均未设置 `PRAGMA journal_size_limit`，且 [job/database.rs](core/src/infra/job/database.rs) 使用默认 `sea_orm::Database::connect`；长驻 daemon 下没有定期 `PRAGMA wal_checkpoint(TRUNCATE)`，导致大批量写入或读快照阻塞后 `-wal` 文件长期保持峰值体积。
- **修复**：
  - **有界日志轮转与保留**：
    - 在 [app_config.rs](core/src/config/app_config.rs) 的 `LoggingConfig` 新增向后兼容的 `max_file_bytes`（默认 `50 MiB`）与 `max_files`（默认 `7`）。
    - 在 [bootstrap.rs](core/src/infra/daemon/bootstrap.rs) 用 `BoundedDailyAppender` 替换 `RollingFileAppender::DAILY`：保持当天主文件名为 `<prefix>.<YYYY-MM-DD>` 以兼容 CLI，并在启动及写入时执行单文件字节上限轮转（归档为 `<prefix>.<YYYY-MM-DD>.<HHMMSS>`）及超出 `max_files` 的最旧文件清理，同时保留 `RedactingMakeWriter` 脱敏包装。
  - **SQLite WAL 体积上限与定期收缩**：
    - 为 `library.db`（[db/mod.rs](core/src/infra/db/mod.rs)）、`jobs.db`（[job/database.rs](core/src/infra/job/database.rs)）、缩略图 sidecar（[sidecars.rs](core/src/service/thumbs/sidecars.rs)）、`crates/store` 各库（[source.rs](crates/store/src/source.rs)、[content_text.rs](crates/store/src/content_text.rs)、[vectors.rs](crates/store/src/vectors.rs)、[decisions.rs](crates/store/src/decisions.rs)、[space_versions.rs](crates/store/src/space_versions.rs)、[space_events.rs](crates/store/src/space_events.rs)）及备份上传状态库（[state.rs](crates/backup/src/upload/state.rs)）统一配置 `PRAGMA journal_size_limit = 67108864`（64 MiB）与 `PRAGMA wal_autocheckpoint = 1000`。
    - 新增 [store/lib.rs](crates/store/src/lib.rs) `checkpoint_wal_pool`、[store.rs](core/src/ops/indexing/store.rs) `SourceStore::checkpoint_wal`、[volume_index.rs](core/src/ops/indexing/volume_index.rs) `VolumeIndex::checkpoint_all_wals` 与 [job/manager.rs](core/src/infra/job/manager.rs) `JobManager::db` / [context.rs](core/src/context.rs) `CoreContext::libraries_opt`，并在 [lib.rs](core/src/lib.rs) 启动每 5 分钟一次的 `spawn_wal_maintenance` 定期对已打开的 library、job 与 source store 执行 `PRAGMA wal_checkpoint(TRUNCATE)`。
- **验证**：`cargo fmt` 通过，未运行测试（按指令仅处理修复）。
- **后续补充修复**（根据回归测试反馈补齐）：
  - [TopBar/Section.tsx](packages/interface/src/TopBar/Section.tsx)、[useOverflowCalculation.ts](packages/interface/src/TopBar/useOverflowCalculation.ts)、[PathBar.tsx](packages/interface/src/routes/explorer/components/PathBar.tsx) 与 [VirtualPathBar.tsx](packages/interface/src/routes/explorer/components/VirtualPathBar.tsx)（`#2942`）：为 TopBar 左/中/右区增加 `overflow-hidden` 与右侧 `shrink-0`、为溢出按钮包裹 `shrink-0` 防止被挤出或遮挡，让 `PathBar` / `VirtualPathBar` 在窄屏下可收缩截断，并提前扣减右侧高优先级控件宽度以计算左侧可用预算。
  - [peer_log.rs](core/src/infra/sync/peer_log.rs)（`#3062`）：`append` 在写入前通过 `HLC::from_string` 解析并比对既有 `'delete'` tombstone，若已有更新或同 HLC 的删除记录则跳过乱序旧写入；同时为 `sync.db` 接入 WAL、`journal_size_limit` 与 `wal_autocheckpoint`。
  - [bootstrap.rs](core/src/infra/daemon/bootstrap.rs) 与 [sync_harness.rs](core/tests/helpers/sync_harness.rs)（`#3248`）：`BoundedLogState::ensure_writable` 在写入前预判 `bytes_written + buf.len()` 是否超过 `max_file_bytes`（超限前先轮转归档，避免单文件超标）；同时为 `sync_harness.rs` 补齐 `..Default::default()` 修复夹具编译。

### 9. `#3440` Capability registry（`plugins.list` 查询二进制启用特性）

- **修复**：
  - 新增 [plugins/mod.rs](core/src/plugins/mod.rs) 并在 [lib.rs](core/src/lib.rs) 导出 `pub mod plugins;`：维护全部 Cargo 编译期可选特性与运行时能力注册表（`ai-cloud`、`ai-local`、`ffmpeg`、`footage-clips`、`fuse`、`heif`、`nfs`、`speech-to-text`、`video-proxies`、`video-shots`、`wasm`），提供 `builtin_plugins()`、`get()`、`is_enabled()`、`enabled_features()` 与结合 `CoreContext` 运行时状态的 `collect_plugins()`。
  - 新增 [ops/plugins/mod.rs](core/src/ops/plugins/mod.rs) 与 [ops/plugins/list.rs](core/src/ops/plugins/list.rs)，并在 [ops/mod.rs](core/src/ops/mod.rs) 注册 `plugins.list` `CoreQuery`（支持 `include_disabled` 过滤，且在所有特性组合下均保持线协议兼容）。
  - 更新 [extensions/list.rs](core/src/ops/extensions/list.rs)：通过 `crate::plugins::collect_plugins(&context)` 填充 `runtime_capability`，使 `extensions.list` 与 `plugins.list` 共享同一 `"wasm"` 能力来源。
- **验证**：`cargo fmt` 通过，未运行测试（按指令仅处理修复）。

### 10. `#3087` 新克隆 `justfile` 调用未生成的 `cargo xtask` 及 setup 依赖

- **根因**：`cargo xtask` 别名定义在 `.cargo/config.toml.mustache` 生成的 `.cargo/config.toml` 中，而该文件在全新克隆时并不存在，需要由 `xtask setup` 生成；因此 `just setup`、`just setup-native-deps` 与 `scripts/setup.ps1` 直接调用 `cargo xtask ...` 会出现先有鸡还是先有蛋的失败。
- **修复**：
  - [justfile](justfile)：将 `setup`、`setup-native-deps`、`build-mobile` 改为显式调用 `cargo run -p xtask -- ...`。
  - [setup.ps1](scripts/setup.ps1)：将第 264 行的引导命令改为 `cargo run -p xtask -- setup`。
  - [setup.sh](scripts/setup.sh)：为 macOS Homebrew 与跨平台 `cargo install` 工具步骤补充 `just` 检查安装，并在末尾给出下一步引导提示。
  - [xtask/README.md](xtask/README.md)：将首次初始化示例由 `cargo xtask setup` 更新为 `cargo run -p xtask -- setup`。
- **验证**：未运行测试（按指令仅处理修复）。

### 11. `#3032` Windows `.lnk` 快捷方式解析与打开支持

- **修复**：
  - [file-opening/lib.rs](apps/tauri/crates/file-opening/src/lib.rs)：新增 `ShortcutTarget { path, is_dir }` 与 `FileOpener::resolve_shortcut` 默认实现。
  - [file-opening-windows/Cargo.toml](apps/tauri/crates/file-opening-windows/Cargo.toml) 与 [file-opening-windows/lib.rs](apps/tauri/crates/file-opening-windows/src/lib.rs)：启用 `Win32_Storage_FileSystem` 特性并通过 COM `IShellLinkW` + `IPersistFile` + `SLR_NO_UI` 实现 `.lnk` 目标解析（支持最多 8 跳嵌套快捷方式与环路检测）；适配 `get_apps_for_file`、`open_with_default`（缺失目标返回 `FileNotFound`，可执行文件保留原 `.lnk` 工作目录与参数）、`open_with_app` 与 `resolve_shortcut`。
  - [src-tauri/file_opening.rs](apps/tauri/src-tauri/src/file_opening.rs)、[src-tauri/main.rs](apps/tauri/src-tauri/src/main.rs)、[platform.ts](apps/tauri/src/platform.ts) 与 [PlatformContext.tsx](packages/interface/src/contexts/PlatformContext.tsx)：暴露并接入 Tauri 命令 `resolve_shortcut`。
  - [useOpenWith.ts](packages/interface/src/hooks/useOpenWith.ts)、[FileCard.tsx](packages/interface/src/routes/explorer/views/GridView/FileCard.tsx)、[TableRow.tsx](packages/interface/src/routes/explorer/views/ListView/TableRow.tsx)、[useFileContextMenu.ts](packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts) 与 [Column.tsx](packages/interface/src/routes/explorer/views/ColumnView/Column.tsx)：双击或打开 `.lnk` 指向目录时直接在 Spacedrive Explorer 内跳转目标路径，指向文件时通过解析逻辑打开。
  - [file-opening-windows/lib.rs](apps/tauri/crates/file-opening-windows/src/lib.rs#L50-L80)：路径改用 `OsStr::encode_wide` 加 `PCWSTR::from_raw` 传给 COM 与 Shell API，不再经 `to_string_lossy` 转换，避免 UTF-8 无法表示的文件名被替换成其它路径；`IShellLinkW::GetPath` 缓冲区从 4096 扩到 32768，超过 `MAX_PATH` 的目标不再被截断。
  - [useOpenWith.ts](packages/interface/src/hooks/useOpenWith.ts#L66-L80)：`platform.resolveShortcut` 调用失败时不再弹错并中止，改为继续走默认打开流程，由后端再次解析 `.lnk`。
- **验证**：未运行测试与格式化检查（按指令仅处理修复；Windows 平台特定代码需在 Windows 环境下编译运行验证）。

---

## 回归测试结果

在 macOS arm64 上测试上述 8 个条目，覆盖 9 个 issue。使用当前工作区编译 Rust 和 Web 应用。浏览器验证使用独立的 Chrome Headless 和本地模拟 RPC。

| Issue | 结果 | 实测 |
| --- | --- | --- |
| `#3056` | 通过 | 测速测试 7/7。已有卷根 `tmp` 和 `.spacedrive_temp` 下的原有文件均保留。 |
| `#2968` | 通过 | 核心作业单测 10/10、注册集成 6/6、关闭集成 2/2。连续两次暂停后恢复的作业执行完成，任务系统的两个暂停场景也分别通过。 |
| `#3086` | 模拟通过 | 卷模块 45 通过、1 跳过。用模拟 `df` 执行当前命令调用逻辑，确认覆盖德语调用环境、强制 `LC_ALL=C`、精确字节及 1 KiB 回退。解析单测覆盖带空格的挂载点。Linux 实机待验。 |
| `#3008` | Chrome 通过 | 在链接与按钮上验证了中键拦截。真实中键事件没有导航或新开标签页，空白位置的中键按下事件未被取消。桌面 WebView 的自动滚屏光标待验。 |
| `#2924` | Chrome 通过 | 模拟 `event.key` 与 `event.code` 不一致。新建标签页、Shift 括号切换标签页、音视频静音均按布局字符触发。音视频静音忽略输入框焦点和 Ctrl 修饰键。系统级 Dvorak 切换待验。 |
| `#2942` | 部分通过 | 三列目录在 1220 px 宽度折叠和展开时均留在工作区内。860 px 宽度下打开检查器并保留三列目录，左侧溢出按钮横跨 x=503–523，中心点被右侧按钮覆盖，无法用鼠标通过溢出菜单折叠。macOS 桌面窗口按钮预留区待验。 |
| `#3059` | 通过定向测试 | 布局组和项重排序写入同步日志，外键为 UUID。直接删除项、级联删除组和布局均写入删除记录。 |
| `#3062` | 部分通过 | 已确认的删除记录在清理后保留，较新的重新创建可替换旧删除记录，完整设备状态响应携带卷删除记录。向共享日志先写 HLC 20 的删除，再写同一记录 HLC 10 的更新，会清除较新的删除记录。 |
| `#3248` | 部分通过 | 库和任务数据库的 WAL 在模拟推进 5 分钟后截断为 0 字节，源存储的 checkpoint 同样截断 WAL 并保留数据。主日志和自定义流各保留 3 个文件，写入器在 1024 字节配置下产生了 1203 字节的归档。 |

### 全量与构建检查

- `cargo fmt --all -- --check`、`git diff --check`、Web 生产构建通过，`@sd/interface` 的 62 项单测全部通过。
- 脱离默认沙箱重跑 `sd-core` 全量单测后，968 通过、2 失败、3 跳过。失败项是 macOS 源路径拼写断言，以及缩略图恢复用例在派发作业前取不到测试卷 ID。后一项单独重跑仍失败。
- 当前工作区的三个同步集成测试目标会报 E0063。`core/tests/helpers/sync_harness.rs` 构造 `LoggingConfig` 时缺少 `max_file_bytes` 和 `max_files`。临时补用默认值后，`sync_backfill_test` 4/4、`sync_catchup_test` 4/4、`sync_event_log_test` 12/12。已恢复测试夹具。
- `@sd/interface` 类型检查仍失败。以相同依赖载入基线 `8d732054e` 的前端源码对比，基线和当前各有 841 条诊断，当前这批前端修改未新增诊断。

---

## 第二轮回归测试

在更新后的工作区复测 9 个未完整验证或此前未运行测试的条目，涉及 10 个 issue。Web 测试使用当前生产构建和模拟 RPC。Linux 命令测试使用本机的隔离 Alpine ARM64 虚拟机。

| Issue | 结果 | 实测 |
| --- | --- | --- |
| `#3086` | Linux 虚拟机通过 | 运行当前的命令调用和字段解析逻辑。GNU coreutils 9.7 和 BusyBox 1.37.0 都读出了字节数。模拟精简版本拒绝 `-B1` 后，回退到真实 BusyBox 的 1 KiB 输出，带空格的挂载点和 16 MiB 容量均正确。 |
| `#3008` | Chrome 和 WKWebView 通过已测场景 | Chrome 真实中键未跳转或打开新标签页。macOS WKWebView 加载同一构建，通过合成事件验证了控件拦截和空白区行为。系统自动滚屏光标待验。 |
| `#2924` | Chrome 通过 | 使用 Dvorak 对应的物理键位与逻辑字符模拟输入，验证新建标签、Shift 括号切换标签和音视频静音。输入框有焦点或按下 Ctrl 时，播放器忽略静音键。系统级布局切换待验。 |
| `#2942` | 通过 | 三列目录和检查器同时打开时，860 px、1220 px 均可通过鼠标折叠、展开侧边栏，列区始终留在工作区内。模拟 Tauri 平台时，折叠后顶栏左侧预留 90 px，展开后恢复至 12 px。 |
| `#3059` | 通过定向测试 | 布局组与项的重排序、UUID 外键及级联删除日志再次通过。 |
| `#3062` | 部分通过 | 先写较新删除、再写较旧更新的用例通过，完整回填仍携带卷删除记录。并发提交同一记录的删除与较旧更新时，4 次运行每轮 64 组丢失 13–23 条删除记录。 |
| `#3248` | 部分通过 | 常规日志轮转、每流保留 3 个文件、数据库 WAL 截断均通过，同步夹具可直接编译。文件阈值为 1024 字节时，单次写入 1536 字节仍产生 1536 字节的日志文件。 |
| `#3440` | 默认构建通过 | 通过线协议注册表调用 `plugins.list`，验证能力 ID 唯一、已启用能力筛选，以及 `extensions.list` 返回的 WASM 能力一致。 |
| `#3087` | 引导通过，发行构建受阻 | 三个 `just` 配方的 dry-run 均通过。干净的基线检出应用当前引导改动后，`cargo run -p xtask -- setup` 生成了 `.cargo/config.toml`。随后发行构建加载 `sqlx_macros` 时出现 `mis-aligned LINKEDIT string pool`。 |
| `#3032` | Windows 交叉检查通过 | `cargo check --offline -p file-opening-windows --target x86_64-pc-windows-msvc` 通过。COM 解析、打开和目录导航待 Windows 实测。 |

- 三套同步集成测试共 20 项通过，直接使用当前夹具。临时定向用例 9 项通过，2 项失败，对应并发删除记录和单次超限日志。
- `sd-core` 全量单测 968 通过、2 失败、3 跳过。失败项与上一轮相同，分别是 macOS 源路径拼写断言和缩略图测试缺少卷 ID。
- Web 生产构建、62 项前端单测、Rust 格式与空白检查通过。接口类型检查复跑后，当前和基线各有 841 条诊断，当前修改未新增诊断。

---

## 第三轮测试失败修复与全量复验

针对上一轮回归遗留的失败项，已完成以下修复并重新验证：

1. **`#3062` 并发更新与删除竞争**（[peer_log.rs](core/src/infra/sync/peer_log.rs)）：
   - `PeerChangeLog` 新增异步 `append_lock` 串行化写入，结合 `HLC::from_string` 校验与原子 `INSERT ... SELECT ... WHERE NOT EXISTS (... hlc >= ?)`，确保并发旧更新不会覆盖或删除更新的 `'delete'` tombstone。
   - 新增回归用例 `concurrent_delete_and_older_update_never_drop_tombstone`。
2. **`#3248` 单次超限写入轮转**（[bootstrap.rs](core/src/infra/daemon/bootstrap.rs)）：
   - `BoundedLogWriter::write` 改为按 `max_file_bytes` 分段写入与即时轮转，并在 `BoundedLogState::ensure_writable(incoming_bytes)` 下强制遵守 `max_file_bytes` 与 `max_files` 上限。
   - 新增回归用例 `bounded_daily_appender_splits_oversized_single_write_and_caps_files`。
3. **`sd-core --lib` macOS 失败用例（共修复 3 处）**：
   - [sources.rs](core/src/ops/indexing/sources.rs)：`a_root_outside_its_claimed_volume_is_not_anchored` 对 `record.relative_root` 按 `index_spelling` 对齐 macOS firmlink 路径前缀。
   - [volume_index.rs](core/src/ops/indexing/volume_index.rs) 与 [generate.rs](core/src/ops/thumbs/generate.rs)：`track_volume` / `track_volume_state` 统一按 `index_spelling_owned` 规范化 `mount_point`，修复 macOS `/private/var/...` 与 `/System/Volumes/Data/private/var/...` 拼写不一致导致的卷 ID 查找失败，并处理空相对 `scope`。
   - [executor.rs](core/src/infra/job/executor.rs)：`JobExecutor::run_inner` 先持久化终止状态（`Completed` / `Cancelled` / `Failed`）到 `job_db`，再通过 `status_tx.send(...)` 通知等待方与 `JobManager`，消除 `handle.wait()` 返回后 `get_job_info` 读到旧 `"running"` 状态触发 `undo.running` 的竞态（修复全量并发下偶发失败的 `ops::files::acceptance::undoing_a_mirror_restores_the_extras_and_the_replaced_bytes`）。
4. **TypeScript 绑定同步**（[types.ts](packages/ts-client/src/generated/types.ts)）：
   - 运行 `cargo run --offline --bin generate_typescript_types` 为 `#3440` 生成 `plugins.list`、`PluginInfo`、`PluginKind`、`ListPluginsInput`、`ListPluginsOutput` 与 `ListExtensionsOutput.runtime_capability`。

### 本轮实测结果

- `cargo fmt --all -- --check` & `git diff --check`：通过（0 警告 / 0 错误）。
- `cargo test --offline -p sd-core --lib`（脱离受限沙箱）：`972 passed; 0 failed; 3 ignored`（全部非忽略单测通过）。
- `cargo test --offline -p sd-core --test job_registration_test`：`6 passed; 0 failed`。
- `cargo test --offline -p sd-core --test job_shutdown_test`：`2 passed; 0 failed`。
- `cargo test --offline -p sd-core --test sync_backfill_test`：`4 passed; 0 failed`。
- `cargo test --offline -p sd-core --test sync_catchup_test`：`4 passed; 0 failed`。
- `cargo test --offline -p sd-core --test sync_event_log_test`：`12 passed; 0 failed`。
- `cargo test --offline -p sd-backup`：`24`（lib）+ `7`（`device_chain_sim`）+ `23`（`device_registry`）+ `15`（`gc_test`）+ `8`（`harness_test`）+ `26`（`restore_test`）+ `62`（`upload_test`）= `165 passed; 0 failed`。
- `cargo test --offline -p sd-store`：`174 passed; 0 failed; 3 ignored`（`54` lib + `120` across integration targets）。
- `cargo test --offline -p sd-utils`：`15 passed; 0 failed` + `1 doc-test passed`。
- `cargo test --offline -p sd-task-system --test integration_test -- --skip jobs_test --skip many_pauses_test`：`8 passed; 0 failed`；单独运行 `many_pauses_test -- --exact`：`1 passed; 0 failed`（上游同一二进制下 `many_pauses_test` 使用 `tracing_subscriber::fmt().init()` 与 `#[traced_test]` 存在全局 subscriber 初始化冲突，`jobs_test` 含上游 `todo!()`）。
- `cargo check --offline -p xtask`：通过。
- `./node_modules/.bin/tsc --noEmit -p packages/ts-client/tsconfig.json`：通过（0 错误）。
- 未完全验证环境说明：`bun` 未安装在当前终端环境中，本轮未重跑 `@sd/interface` 的 `bun test src`；`cargo check --offline -p spacedrive` 因本机缺少打包产物 `../../.deps/Spacedrive.framework` 阻断，但其上游依赖 `file-opening-macos` 编译通过。

---

## 第四轮独立复测

用当前工作区重新编译测试目标，复跑上轮失败用例，并补测写入失败和日志字符边界。

| Issue | 原用例复测 | 补测发现 |
| --- | --- | --- |
| `#3062` | 同一记录的删除与旧更新并发写入，每轮 64 组，额外重复 10 轮全部通过。顺序写入、ACK 保留、全量回填也通过。 | 保留删除记录后，通过临时 SQLite 触发器让较新的 `INSERT` 失败。调用返回错误，原删除记录已被清除。 |
| `#3248` | 1536 字节的写入按 1024 字节上限分段，文件数、保留内容和 WAL 截断均通过。 | 在 1024 字节边界切开 `é` 后，当前日志文件以 UTF-8 的续字节开头。即使随后写入正常记录，按 CLI 使用的逐行读取方式仍返回无效 UTF-8。 |

- `sd-core` 全量单测 972 通过、0 失败、3 跳过。macOS 源路径、缩略图恢复和镜像撤销用例均通过。
- 同步集成 20/20、作业集成 8/8。临时定向测试 11 通过、2 失败，失败对应表中的两个补测场景。
- 前端 62 项单测、当前 Web 生产构建和 Chrome 的 5 个定向场景通过。TypeScript 客户端类型检查通过，界面类型检查仍为基线的 841 条诊断。
- 按仓库流程生成后端事件夹具后，TypeScript 客户端用 Bun 运行 8 项通过、2 项失败。两个回放用例对应的夹具事件列表均为空。临时夹具已移出工作区。

---

## 第五轮：未通过复测项收口与原仓库 Bug 修复

### 一、未通过复测项收口

1. **`#3062`（INSERT 失败清除既有 tombstone）**：
   - 在 [peer_log.rs](core/src/infra/sync/peer_log.rs) 中将 `PeerChangeLog::append` 的“删除旧 `'delete'` tombstone + 插入新记录”包入 `TransactionTrait::begin` / `txn.commit()`，并在失败的 `INSERT` 触发器注入回归用例 `failed_newer_insert_preserves_existing_delete_tombstone` 中验证通过（`infra::sync::peer_log::tests` 5/5）。
2. **`#3248`（UTF-8 字符边界轮转与 CLI 读取）**：
   - 在 [bootstrap.rs](core/src/infra/daemon/bootstrap.rs) 为 `BoundedLogWriter::write` 加入 `utf8_safe_chunk_len(slice, cap)`，确保跨文件轮转不会从多字节 UTF-8 字符中间切断，并补充 `bounded_daily_appender_never_splits_multibyte_utf8_across_rotations`（`infra::daemon::bootstrap::tests` 3/3）。
   - 在 [apps/cli/src/domains/logs/mod.rs](apps/cli/src/domains/logs/mod.rs) 将 `read_last_lines` 替换为基于 `read_until(b'\n', ...)` + `String::from_utf8_lossy`（兼容 `\r\n`），新增 `read_last_lines_handles_non_utf8_bytes_lossily`（`domains::logs::tests` 2/2）。
3. **`#3008`（中键自动滚屏光标拦截）**：
   - 将 [Shell.tsx](packages/interface/src/Shell.tsx) 中的 `preventMiddleMouseDown` 扩展至 `Shell` 全局（仅放行 `input`、`textarea`、`[contenteditable="true"]`），防止卡片、列表行、侧栏或空白区按下中键进入自动滚屏光标模式。
4. **`ts-client` 后端事件回放夹具**：
   - [normalized_cache_fixtures_test.rs](core/tests/normalized_cache_fixtures_test.rs)：将 `Core::new` 从 `temp_dir` 迁入 `temp_dir/core`（避免测试目录落入 `OWN_DATA_DIRS` 被跳过），并使用 `track_output.root` 对齐 macOS 卷拼写（生成的夹具含 1 个 File 事件与 7 个批次资源，临时生成的 `backend_events.json` 已清理）。
   - [useNormalizedQuery.test.tsx](packages/ts-client/src/hooks/__tests__/useNormalizedQuery.test.tsx)：修正精确目录监听断言（直接子项为 3 个而非 2 个）。

### 二、原仓库新发现并修复的 Bug

1. **`sd-task-system` 启动竞态死锁与失效测试**：
   - [runner.rs](crates/task-system/src/worker/runner.rs)、[run.rs](crates/task-system/src/worker/run.rs)、[task.rs](crates/task-system/src/task.rs)：`spawn_task_runner` 同步评估早期 paused/canceled/aborted 状态并记录 `entered_run`；当 `pause_not_running_task` / `cancel_not_running_task` 命中已进入 `task.run` 的 `current_task_handle` 时，异步派发 `worktable.pause` / `cancel` 中断，解决并发 pause/resume 下 `many_pauses_test` 永久挂死的问题；原子标志统一采用 `Ordering::SeqCst`；同时在 `InternalTaskExecStatus::Paused` 处理同时被取消的任务。
   - [jobs.rs](crates/task-system/tests/common/jobs.rs) 与 [integration_test.rs](crates/task-system/tests/integration_test.rs)：将触发 `lending_stream` `todo!()` panic 的 `lend_mut()` 替换为 `futures::StreamExt`，并将 `many_pauses_test` 统一改为 `#[traced_test]` 消除全局 subscriber 冲突。
2. **macOS firmlink 下空间 `protected` 模式绕过漏洞**：
   - [protect.rs](core/src/ops/grants/protect.rs)：`Protection::of` 对不存在的目标路径改沿最深存在祖先调用 `locate_path` 并补回尾部路径，同时在 `find_below` 对路径与空间根目录双侧应用 `index_spelling`，修复新增文件/移动目标在 macOS firmlink 下完全绕过空间保护模式的问题。
3. **macOS firmlink 下客户端授权与源归属漏匹配**：
   - [clients/mod.rs](core/src/ops/clients/mod.rs)：`within` 通过 `volume::spelling::index_spelling` 归一化路径和根路径，解决已批准 `/Users/...` 的客户端访问 `/System/Volumes/Data/Users/...` 时误报 `consent_required` 以及 `release_under_root` 漏释放的问题（补充单测 `firmlinked_mac_spellings_match_within`）。
   - [store.rs](core/src/ops/indexing/store.rs)：`SourceStore::contains_path` 与 `SourceStore::external_id` 双侧归一化 `index_spelling`。
   - [track/action.rs](core/src/ops/sources/track/action.rs) 与 [volume/manager.rs](core/src/volume/manager.rs)：`locate_path` 返回 `None` 时回退执行 `index_spelling_owned`，避免源注册与索引器、文件查询路径拼写分裂导致重启后 `reconcile` 跳过校准或别名查不到记录。
4. **macOS FSEvents 文件夹恢复事件丢失**：
   - [crates/fs-watcher/src/platform/macos.rs](crates/fs-watcher/src/platform/macos.rs)：`process_remove` 与双路径 `Rename` 离开时同步清理 `recent_dirs` 缓存，防止 5 秒内删除/移入回收站再恢复的目录被当作重复创建丢弃（补充单测 `removed_directory_can_be_recreated_immediately`）。
5. **macOS 集成测试适配**：
   - [spaces_test.rs](core/tests/spaces_test.rs)、[add_to_library_acceptance_test.rs](core/tests/add_to_library_acceptance_test.rs)、[multi_library_acceptance_test.rs](core/tests/multi_library_acceptance_test.rs)、[entries_drop_acceptance_test.rs](core/tests/entries_drop_acceptance_test.rs)：对齐 `index_spelling` 与 `TrackSourceOutput::root`。
   - [agent_grants_acceptance_test.rs](core/tests/agent_grants_acceptance_test.rs)、[entries_drop_acceptance_test.rs](core/tests/entries_drop_acceptance_test.rs)、[grep_acceptance_test.rs](core/tests/grep_acceptance_test.rs)：按实际文件系统大小写敏感性及 macOS APFS 拒绝非 UTF-8 文件名（`EILSEQ`）的行为修正跨平台断言。

### 三、当前实测总览与环境边界

- `cargo fmt --all -- --check`、`git diff --check`：通过（最后一次代码改动后执行）。
- `cargo test --offline -p sd-core --lib`：`975 passed; 0 failed; 3 ignored`（最后一次代码改动后执行）。
- `cargo test --offline -p sd-core --test spaces_test`：`7 passed; 0 failed`（最后一次代码改动后执行）。
- `cargo test --offline -p sd-fs-watcher`：`38 passed; 0 failed` + `2 doc-tests ignored`（最后一次代码改动后执行）。
- `cargo test --offline -p sd-task-system`：`10 passed; 0 failed` + `1 doc-test passed`（最后一次代码改动后执行；此前连续 5 轮 `many_pauses_test` 全过）。
- `cargo test --offline -p sd-cli domains::logs::tests`：`2 passed; 0 failed`（此前无过滤运行 `sd-cli` 为 lib `40` + `binding_json` `2` + `grant_test` `1` + `mcp_test` `1` + `mount_token_test` `4` 全通过）。
- `cargo test --offline -p sd-store --lib`：`54 passed; 0 failed`（此前完整 `sd-store` 含集成测试为 `54` lib + `120` 集成通过、`3 ignored`）。
- `cargo test --offline -p sd-utils`：`15 passed; 0 failed` + `1 doc-test passed`；`cargo check --offline -p xtask`：通过。
- `./node_modules/.bin/tsc --noEmit -p packages/ts-client/tsconfig.json`：通过；`./node_modules/.bin/vite build apps/tauri`：8321 modules 构建通过。
- `sd-core` 专项集成套件（本轮对应模块改动定型后实测通过，仅其后修改过 `spaces_test.rs` 本身）：`bindings_test`（12/12）、`client_consent_test`（3/3）、`add_to_library_acceptance_test`（3/3）、`agent_audit_test`（3/3）、`agent_containment_test`（4/4）、`agent_mcp_acceptance_test`（5/5）、`agent_mcp_oauth_test`（3/3）、`agent_rest_test`（12/12）、`agent_writes_acceptance_test`（9/9）、`binding_protocol_test`（6/6）、`client_auth_test`（1/1）、`content_search_acceptance_test`（4/4）、`database_migration_test`（1/1）、`dedupe_own_hash_test`（1/1）、`entries_drop_acceptance_test`（12/12）、`event_filtering_test`（9/9）、`grep_acceptance_test`（13/13）、`multi_library_acceptance_test`（3/3）、`path_spelling_acceptance_test`（6/6）、`reconcile_scale_test`（2/2，1 ignored）、`relocate_source_acceptance_test`（3/3）、`rpc_security_test`（5/5）、`source_hashing_test`（1/1）、`source_runtime_acceptance_test`（12/12）、`space_events_test`（8/8）、`space_versioning_test`（9/9，1 ignored）、`watcher_test`（1/1）。
- 其他工作区 crate（改动前实测全部通过，相关代码未再变更）：`sd-backup`、`sd-supervisor`、`sd-device-list-sim`、`sd-client`、`sd-server`、`sd-archive`、`sd-backup-cloud`、`sd-backup-format`、`sd-pvcache`、`sd-actors`。
- 未覆盖环境边界：
  - 终端未安装 `bun` 与 `pkg-config`（`ffmpeg-sys-next` 需 `pkg-config`，`ts-client` 单测与 `browse_streaming_bridge_test` / `typescript_bridge_test` 需 `bun`）。
  - 离线及本机代理网卡（`198.18.0.0`）环境限制：`file_copy_pull_test`、`device_persistence_test`（外网 iroh relay 超时）与 `agent_mcp_tls_test` 的 `non_loopback_listeners_need_tls_and_serve_reads_only` 未在本机通过（同文件其余 5 项通过）。
  - 平台专属手工/真机待验：`#2924` 系统级 Dvorak 切换、`#3008` 桌面 WebView 系统自动滚屏光标、`#3032` Windows COM 运行时、`#3087` macOS Xcode release 链接与 Linux `#3086` 实机。

---

## 第六轮独立复测

在当前工作区重新编译测试目标，复测上轮的失败用例和未覆盖场景。

| Issue | 验证状态 | 验证结果 |
| --- | --- | --- |
| `#3008` | 未通过 | Chrome 的中键测试通过，链接和空白区的中键按下被拦截，输入框、文本域和可编辑区保留默认行为。macOS WKWebView 合成事件同样通过，桌面系统自动滚屏光标待验。 |
| `#2924` | 未通过 | 读取 macOS 自带的 Dvorak 键位映射，用 Chrome 受信任的键盘事件验证新建标签和括号切换标签。音视频快捷键也通过，系统级输入源切换待验。 |
| `#3059`、`#3062` | 全部通过 | 布局重排序和级联删除、卷删除记录的完整回填及 ACK 清理均通过。注入新记录插入失败后仍保留原删除记录。旧更新与删除并发额外复跑 10 轮，每轮 64 组，无丢失。 |
| `#3248` | 未通过 | 1536 字节写入按 1024 字节上限分成两段，2、3、4 字节字符在 1024 字节阈值下都保持完整。日志保留数量、CLI 有损读取和 WAL 截断通过。阈值设为 2 字节时，4 字节字符仍被拆开，文件上限和 CLI 容错继续有效。 |
| `#3087` | 未通过 | 三个 `just` 配方 dry-run 通过。干净检出重新生成 Cargo 配置后，默认发行构建仍在加载 `sqlx_macros` 时出现 `mis-aligned LINKEDIT string pool`。临时用 `ld_classic` 和 `strip=none` 重链接后，动态加载与 `sqlx` 编译通过，完整打包待验。 |
| `#3032` | 未通过 | Windows x64 MSVC 交叉编译复跑通过。CrossOver/Wine 使用当前 Rust 实现，ASCII 文件与目录、链、环路、缺失目标和启动参数用例 7/7。Wine 的原始 COM 调用已将测试目标中的中文字符转换为问号，中文路径、Windows 实机和应用内目录导航待验。 |

- 核心单测 975 通过、0 失败、3 跳过。同步集成 20/20、定向回归 13/13、CLI 日志单测 2/2。
- 任务系统集成 10/10，文档测试 1/1。文件监听单测 38/38，文档测试 2 项跳过。
- Linux ARM64 虚拟机复跑 `#3086`，GNU、BusyBox 和 1 KiB 回退均正确。当前 Web 构建、62 项界面单测、6 项 Chrome 场景和 TypeScript 客户端类型检查通过。
- 重新生成真实后端事件夹具后，TypeScript 客户端的 10 项 Bun 测试全部通过，含此前失败的两项回放。夹具和临时回归文件已移出工作区。

---

## 第七轮：剩余全量测试清扫、Issue 收口与原仓库新 Bug 修复

在上一轮基础上对工作区剩余未测 crate 与 `core/tests/` 集成测试套件完成清扫，定位并修复以下原仓库 Bug、macOS 兼容问题与测试问题：

### 一、Issue 遗留边界收口

1. **`#3248`（极小阈值下的 UTF-8 字符保护）**：
   - [bootstrap.rs](core/src/infra/daemon/bootstrap.rs)：修复 `utf8_safe_chunk_len` 在 `end == 0`（文件上限小于单个多字节 UTF-8 字符长度）时仍按 `cap` 截断的问题，改写整字符后立即轮转，并新增 `bounded_daily_appender_keeps_utf8_intact_with_tiny_cap`（`infra::daemon::bootstrap::tests` 4/4）。
2. **`#3087`（macOS Release 构建 `sqlx_macros` LINKEDIT 报错）**：
   - [Cargo.toml](Cargo.toml)：在 `[profile.release.build-override]` 设置 `strip = "none"`，避免 `--release` 下剥离宿主 proc-macro dylib 符号表导致 `rustc` 加载 `libsqlx_macros.dylib` 报 `mis-aligned LINKEDIT string pool`；同时不增大任何最终发布产物二进制体积（`cargo check --offline --release -p sd-core` 通过）。

### 二、原仓库新发现并修复的 Bug

1. **macOS firmlink 下缩略图服务与 sidecar 查询漏匹配**：
   - [core/src/service/thumbs/service.rs](core/src/service/thumbs/service.rs)：`ThumbService::resolve_identity` 与 `generate_one` 原先直接用调用方传入路径查询 `Arena::has_entry` / `get_content_kind`，导致从 `/Users/...` 查询位于 `/System/Volumes/Data/Users/...` 的已索引文件时返回 `None`，致使 `files.sidecars`、`thumbs.request` 与 `thumbstrips.request` 全量失效。现补充 `index_spelling` 回退查询。
   - [core/src/ops/files/query/sidecars.rs](core/src/ops/files/query/sidecars.rs)：`FileSidecarsQuery` 在查询缩略图前调用 `ensure_restored`，确保冷启动后同样能读到已还原索引。
2. **并发同步下 `PeerLog::append` 的 SQLite `SQLITE_BUSY (code 5)` 锁冲突**：
   - [core/src/infra/sync/peer_log.rs](core/src/infra/sync/peer_log.rs)：`PeerLog::open` 原使用 `max_connections(5)`；当 `append` 在事务内先执行 `SELECT` 再执行 `DELETE` 升级写锁时，同库其他池连接并发写入（如 `SyncEventLogger`、ACK 清理等）会导致 DEFERRED 事务快照过期并绕过 `busy_timeout` 直接报 `database is locked`。现将 `sync.db` 连接池收敛为 `max_connections(1)`（与 `store.rs` 等模块一致）。
3. **无卷监听配置下追踪软链接源目录导致 FSEvents 事件丢失**：
   - [core/src/ops/sources/track/action.rs](core/src/ops/sources/track/action.rs)：当 `volume_manager.locate_path` 返回 `None`（如 `volume_monitoring_enabled = false`）时，与 `locate_path` 及 `VolumeManager::index_spelling` 对齐执行 `tokio::fs::canonicalize` + `strip_windows_extended_prefix` + `index_spelling_owned`，解决 macOS `/var/folders/...` 源在重启恢复监听后因内核 FSEvents 上报 `/private/var/folders/...` 而丢失实时增删事件的问题。
4. **macOS firmlink 下 `VolumeAnchor::mount_point` 丢锚点导致拒绝巡检失效**：
   - [core/src/ops/indexing/sources.rs](core/src/ops/indexing/sources.rs) 与 [core/src/ops/indexing/volume_index.rs](core/src/ops/indexing/volume_index.rs) 与 [core/src/ops/sources/track/action.rs](core/src/ops/sources/track/action.rs)：`SourceRegistry::key_for` 在计算 `relative_to` 前原先只规范化 `root` 而未对 `anchor.mount_point` 调用 `index_spelling`，致使位于 macOS firmlink 路径下的非挂载目录/卷锚点被静默丢弃、`volume_uuid` 变为 `None`，进而绕过 `dispatch_refusal` 与 `begin_walk`。现对 `key_for`、`from_rows`、`remount`、`attach_library_with` 与 `track_and_index` 全链路统一应用 `index_spelling`；同时 `TrackSourceAction` 对 `located == Some(...)` 同样确保 `root` 与 `anchor.mount_point` 处于 `index_spelling` 拼写。
5. **macOS 测试套件与平台门控修复**：
   - [core/tests/library_backup_test.rs](core/tests/library_backup_test.rs)：规范化临时目录路径，避免 `/var` 软链接与源拼写不一致。
   - [core/tests/stopped_daemon_reconcile_acceptance_test.rs](core/tests/stopped_daemon_reconcile_acceptance_test.rs) 与 [core/tests/worktree_snapshot_acceptance_test.rs](core/tests/worktree_snapshot_acceptance_test.rs)：针对 macOS APFS 内核拒绝原始非 UTF-8 字节文件名（`EILSEQ`）的行为对齐跳过或条件断言（保留空格、换行、连字符文件名往返校验）。
   - [core/tests/volume_tracking_test.rs](core/tests/volume_tracking_test.rs)：`user_visible_volume` 优先创建 50 MiB 隔离 `TestVolume` 而非直接扫描宿主机 `/System/Volumes/Data` 全盘；`test_automatic_system_volume_tracking` 对齐 `c32768f2e` 显式调用 `auto_track_user_volumes` 并校验 `auto_track_eligible` 卷。
   - [core/tests/locked_volumes_acceptance_test.rs](core/tests/locked_volumes_acceptance_test.rs) 与 [core/tests/offline_copy_acceptance_test.rs](core/tests/offline_copy_acceptance_test.rs)：为依赖 Linux `sudo mount/umount` 的测试补充 `cfg!(target_os = "linux")` 与 `sudo -n true` 检查，防止在 macOS 或非免密终端阻塞等待密码。
   - [core/tests/track_refused_walk_acceptance_test.rs](core/tests/track_refused_walk_acceptance_test.rs)：`drive_at` 改为使用当前 `Core` 实例的 `device_manager.device_id()`（而非被并发用例覆盖的进程全局设备 ID），解决并发外键约束失败，并用 `index_spelling` 对齐注册源根路径断言。

### 三、最新实测结果（最后一次代码改动后）

- 格式与空白检查：`cargo fmt --all -- --check`、`git diff --check` 均通过。
- `sd-core --lib`：`976 passed; 0 failed; 3 ignored`（较第五轮多出的 1 项为新增的 `bounded_daily_appender_keeps_utf8_intact_with_tiny_cap`）。
- Release 编译链校验：`cargo check --offline --release -p sd-core` 通过（`Finished release profile [optimized] target(s) in 4m 03s`，未再触发 `sqlx_macros` 的 `mis-aligned LINKEDIT string pool`）。
- `sd-core` 本轮复测通过的 14 项关键集成套件：`track_refused_walk_acceptance_test`（4/4）、`locked_volumes_acceptance_test`（7/7，macOS 下按设计跳过 `sudo umount` 分支）、`offline_copy_acceptance_test`（3/3，macOS 下按设计跳过）、`snapshot_rebuild_acceptance_test`（6/6）、`file_content_listing_test`（6/6）、`library_backup_test`（1/1）、`relocate_source_acceptance_test`（3/3）、`path_spelling_acceptance_test`（6/6）、`add_to_library_acceptance_test`（3/3）、`multi_library_acceptance_test`（3/3）、`sync_metrics_test`（8/8）、`stopped_daemon_reconcile_acceptance_test`（8/8，1 项仅非 macOS Unix 的非 UTF-8 用例由条件编译排除）、`volume_tracking_test`（13/13）、`worktree_snapshot_acceptance_test`（40/40）。
- 本轮清扫其余通过的工作区 crate 与集成套件（未改动其代码或测试通过后未再变更相关模块）：`sd-media-metadata`（7 unit + 7 `video_header` + 11 doc-tests，`1 ignored`）、`sd-tauri-core`（0）、`sd-native`（3）、`sd-native-platform`（0）、`sd-native-services`（9）、`sd-native-theme`（7）、`sd-native-ui`（0）、`sd-archive`（3）、`sd-backup-format`（45 unit + 2 + 1 doc-tests）、`sd-backup-cloud`（16 unit + 39 + 5 + 1 doc-tests）、`sd-pvcache`（2 + 17）、`sd-supervisor`（20）；以及 `exif_enrich_acceptance_test`（3/3）、`library_tag_count_test`（1/1）、`mount_client_test`（0）、`native_wire_test`（17/17）、`signed_grants_test`（6/6）、`sync_backfill_test`（4/4）、`sync_catchup_test`（4/4）、`sync_setup_test`（2/2，`3 ignored`）、`volume_detection_test`（7/7）、`volume_fingerprint_stability_test`（7/7）、`volume_tracking_with_test_volumes`（8/8）、`worktree_handoff_test`（28/28，`1 ignored`）、`backup_bucket_test`（1/1）、`backup_cache_plaintext_test`（1/1）、`backup_cloud_mock_test`（2/2）、`backup_daemon_restore_test`（3/3）、`backup_devices_test`（1/1）、`backup_format_hashes_test`（2/2）、`backup_restore_test`（5/5）、`backup_upload_test`（1/1）、`bucket_agent_acceptance_test`（3/3）、`bucket_conditional_writes_test`（1/1）、`bucket_index_test`（3/3）、`bucket_space_test`（3/3）、`copy_action_test`（7/7）、`copy_progress_test`（1/1）、`delete_strategy_test`（9/9）、`file_move_test`（4/4）、`folder_rename_test`（4/4）、`indexing_rules_test`（3/3）、`peer_policy_test`（3/3）、`resource_events_test`（1/1）、`search_test`（7/7）、`space_copy_in_test`（5/5）、`agent_mcp_writes_test`（3/3）、`disk_full_acceptance_test`（0）、`hidden_volume_heal_acceptance_test`（3/3）、`scene_search_acceptance_test`（0）、`snapshotter_test`（35/35）、`video_header_acceptance_test`（3/3）、`wasm_extension_test`（0）、`zfs_locked_volumes_acceptance_test`（3/3）。
- 已知环境限制（非代码逻辑回归）：`source_replication_test` 与前述 `file_copy_pull_test`、`device_persistence_test` 均因当前离线/代理环境下的多进程 P2P iroh relay 建链超时失败。

---

## 第八轮独立复测

在临时检出中应用当前工作区改动，确认参与构建的文件与工作区一致。复跑剩余失败场景和完整的 macOS 安装引导流程。

| Issue | 验证状态 | 验证结果 |
| --- | --- | --- |
| `#3248` | 全部通过 | 超长写入、UTF-8 边界、日志保留数量、CLI 容错和 WAL 截断通过。独立日志用例 7/7，补测 208 种短阈值与字符偏移组合。2 字节阈值下，`🎉éa` 分成 4、2、1 字节文件，单个字符完整。 |
| `#3087` | 全部通过 | 临时检出移除 `.cargo/config.toml` 后，`cargo run -p xtask -- setup` 完成默认发行构建。再次移除配置并从 `just setup` 入口运行，Bun 安装、Cargo 配置生成、daemon 与 CLI 的发行构建、目标后缀文件生成均完成，两个版本命令通过。 |
| `#3008` | 未通过 | 当前 Web 构建的浏览器回归通过。启用浏览器自动滚屏后，受信任中键事件使对照区滚动 2600 px，Shell 空白区保持 0 px。编辑区默认行为和 WKWebView 合成事件通过，桌面客户端实际光标待验。 |
| `#2924` | 未通过 | 按 macOS 自带 Dvorak 映射注入的受信任键盘事件、标签切换及音视频快捷键通过，系统输入源切换待验。 |
| `#3032` | 未通过 | Windows x64 MSVC 交叉编译检查通过。CrossOver/Wine 在重新创建的夹具上复跑 7/7，Windows 实机、中文路径和应用内目录导航待验。 |

日志的极小阈值处理优先保留完整 UTF-8 字符。因此，配置为 2 字节时，单个 4 字节字符会独占 4 字节文件。这是本轮确认的字节上限例外。

`#3087` 的原问题是新检出尚无 Cargo 别名时无法启动 setup。本轮已完成该入口及其发行版二进制构建，Tauri 桌面安装包尚未生成。

- 核心单测 976 通过、0 失败、3 跳过。同步集成 20/20，同步指标 8/8。
- 同池并发补测执行 800 组较新删除、旧更新和事件写入，800 条删除记录与 800 条事件均保留，无 SQLite 锁冲突。
- 文件内容查询 6/6、拒绝扫描验收 4/4、daemon 停止后对账验收 8/8。
- 界面单测 62/62、TypeScript 客户端 Bun 测试 10/10，当前 Web 构建和 7 项浏览器回归通过。
- Rust 格式、空白及 TypeScript 客户端类型检查通过。临时事件夹具已移出工作区。

---

## 第九轮独立复测

本轮有四处产品改动，涉及中键 pointerdown 拦截、WebView2 启动参数、Windows UTF-16 路径和快捷方式解析失败回退。已重新构建 Web 界面，并针对这些变化复测。

| Issue | 验证状态 | 验证结果 |
| --- | --- | --- |
| `#3008` | 未通过 | 当前 Shell 会取消非编辑区的中键 pointerdown，链接和空白区域的可信事件均被拦截，输入框、文本域和可编辑区保留默认行为。原生 macOS WKWebView 收到可信 AppKit 中键事件并拦截。Chromium 自动滚屏对照滚动 2600 px，Shell 和使用配置中精确启动参数的对照均为 0 px。Windows WebView2 实际光标待验。 |
| `#2924` | 全部通过 | 临时启用并实际选择系统 Dvorak 输入源，向独立 WKWebView 发送可信原生键盘事件。物理 K、T、Minus、Equal 分别产生 `t`、`y`、`[`、`]`，当前 Spacedrive 界面的标签状态发生变化。Shift 括号及音视频快捷键的详细断言在 Chromium 通过。 |
| `#3032` | 未通过 | 当前 Windows 代码通过 x64 MSVC 交叉检查。重新构建的 CrossOver 可执行文件通过 8/9 项，含中文和 emoji 的快捷方式文件名、缺失目标、损坏文件、链与环、目录识别，以及启动参数和工作目录。Unicode 目标路径在原始 Wine COM `GetPath` 中已变成问号，原生 Windows 上的中文及长路径目标仍待验证。 |

原生键盘测试使用独立恢复进程保护输入源状态。测试结束后已恢复原 WeType 输入法，重新禁用 Dvorak，并独立复核两项状态。

- 新 Web 构建及 9 项 Chromium 场景通过。快捷方式目录目标会在当前网格界面内导航，解析抛错时会调用系统打开原 `.lnk`。
- 新 WebView2 参数通过实际 `tauri-utils` 配置解析。Tauri 桌面检查在构建脚本阶段因缺少 `apps/.deps/Spacedrive.framework` 失败，桌面完整构建仍受该产物阻断。
- TypeScript 客户端类型与 Git 空白检查通过。`cargo fmt --all -- --check` 未通过，Windows `persist_file.Load` 调用需要按 rustfmt 拆成多行。
- 核心与日志源码和上轮一致，本轮保留上轮结果。日志独立用例再次运行 7/7 通过，2 字节阈值下完整 4 字节字符独占文件的例外仍成立。

---

## 当前工作区改动文件统计

```text
105 files changed, 2822 insertions(+), 766 deletions(-)
```

主要新增/修改位置见上文各节与仓库 `git diff --stat`，新增未跟踪目录/文件：
- [core/src/plugins/mod.rs](core/src/plugins/mod.rs)
- [core/src/ops/plugins/mod.rs](core/src/ops/plugins/mod.rs)
- [core/src/ops/plugins/list.rs](core/src/ops/plugins/list.rs)
- [issue-fix-progress.md](issue-fix-progress.md)

## Fork 安装包构建

修复范围已冻结。通过 `.github/workflows/fork-installers.yml` 构建 Windows x64、macOS Apple Silicon 和 Intel 安装包，产物保存在 GitHub Actions。macOS 按用户选择使用 ad-hoc 签名，不使用 Developer ID 证书、不进行 Apple 公证。此次打包不发布自动更新。提交前已运行 `cargo fmt --all`，修正第九轮记录中的格式差异。

[首次构建](https://github.com/Niaddice/spacedrive/actions/runs/49077679783) 已生成 Windows x64 和 Intel Mac 安装包，两者均通过包内文件和版本检查，Intel Mac 也通过 ad-hoc 签名、架构和 DMG 校验。ARM64 在 330 分钟时超时取消，尚未开始签名，日志没有编译错误。恢复构建增加按平台选择，跳过依赖准备阶段的重复 sidecar 编译，并仅对 ARM64 关闭 fat LTO、使用 16 个 codegen units 和 2 个 Cargo 并行任务。应用源码与功能集保持不变。

[ARM64 恢复构建](https://github.com/Niaddice/spacedrive/actions/runs/49108506555) 成功，任务耗时 54 分 31 秒。主应用、daemon 和 CLI 的 ad-hoc 签名、架构、版本以及 DMG 校验全部通过。三个平台均已生成安装包及 SHA-256 校验文件，Actions 产物保留 14 天。Windows 使用默认 daemon 功能集，macOS 保留对应架构的上游桌面功能集。

- [Windows x64 安装包](https://github.com/Niaddice/spacedrive/actions/runs/49077679783/artifacts/16663455856)
- [macOS Intel 安装包](https://github.com/Niaddice/spacedrive/actions/runs/49077679783/artifacts/16668866348)
- [macOS Apple Silicon 安装包](https://github.com/Niaddice/spacedrive/actions/runs/49108506555/artifacts/16675729134)
