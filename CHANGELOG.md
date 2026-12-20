# Changelog

All notable changes to this project are documented in this file. 所有显著变更记录于此。
The format is based on [Keep a Changelog](https://keepachangelog.com/); tags are `V`-prefixed (`V1.3.0`).

## [Unreleased]
<!-- zh -->
### 变更
- 已基于 ZCode 4.2.1（桌面 4.2.1.11467 / 引擎 0.18.4，实测 2026-12-20）复核，完全兼容：相较 4.1.2 仅新增三个可空列（`dwf_run.quota_resume_json`、`tasks.pinned_revision`、`tasks.archived_revision`）和两个只在插入 / 更新时触发的索引触发器，磁盘上没有新增按会话存放的位置。除在真实数据上运行列表、删除计划与详情外，并首次在真实数据库的快照副本上完整演练了备份、级联删除（含受限模式的拒绝与放行）、完整性校验与恢复。
- 仓库新增兼容性审计工具：`tools/audit/` 下的只读探测脚本，以及 `cargo run -p zsm-core --example livecheck`（在真实数据上只读运行现有逻辑）和 `--example dryrun`（仅在快照副本上演练备份、删除、校验与恢复）；步骤见 `tools/audit/README.md`。另有两个不依赖 npm 的前端检查：`tools/check_ui.mjs`（元素 id、翻译键、占位符）与 `tools/check_embedded.mjs`（确认 release 程序内嵌的是当前前端）。
### 修复
- 删除结果的分表统计一直漏掉 `part`（消息片段，通常是最大的一张表）：ZCode 的 schema 用 `ON DELETE CASCADE` 外键把片段挂在消息上，而 zsm 内置的 SQLite 默认启用外键——原先先删 `message`，片段已被 SQLite 顺带级联删除，轮到 `part` 时已无行可删，结果里便显示 0（数据其实已删净，删除计划里的数字也是对的）。现在 `part` 先于 `message` 删除，结果统计与计划逐表一致。测试夹具补上了真实 schema 的外键，此前测试运行在与真实数据库不同的规则下。
<!-- en -->
### Changed
- Verified against ZCode 4.2.1 (desktop 4.2.1.11467 / engine 0.18.4, 2026-12-20) - fully compatible. Compared with 4.1.2 it only adds three nullable columns (`dwf_run.quota_resume_json`, `tasks.pinned_revision`, `tasks.archived_revision`) and two index triggers that fire on insert / update only, and no new per-session location appeared on disk. Besides running the list, the delete plans and the detail view on the live data, a backup, a cascade delete (limited mode refusals and allowances included), the integrity check and a restore were rehearsed for the first time on a snapshot copy of the real databases.
- The repository now carries the compatibility audit: the read-only probes under `tools/audit/`, plus `cargo run -p zsm-core --example livecheck` (the shipped logic on the real data, read-only) and `--example dryrun` (backup, delete, verify and restore, on a snapshot copy only) - steps in `tools/audit/README.md`. Two npm-free frontend checks come with it: `tools/check_ui.mjs` (ids, translation keys, placeholders) and `tools/check_embedded.mjs` (the release exe carries the current frontend).
### Fixed
- The per-table statistics of a deletion had always left out `part` (the message parts, usually the largest table). ZCode's schema hangs parts on messages through an `ON DELETE CASCADE` foreign key and zsm's bundled SQLite enforces foreign keys: with `message` deleted first, SQLite took the parts along, the `part` step found nothing left and reported 0 (the rows were gone all the same, and the plan showed the right number). `part` is now deleted before `message` and the statistics match the plan table by table. The test fixture carries the foreign keys of the real schema; the tests used to run under different rules than the real databases.

## [1.7.0] - 2026-12-02
<!-- zh -->
**已基于 ZCode V4.1.2（实测 2026-12-02）验证数据库与磁盘布局兼容性：** `cli/db/db.sqlite`（26 张表）与 `v2/tasks-index.sqlite`（17 张表）无新增未覆盖的会话关联表或破坏性列变更，完全兼容。
### 新增
- 支持缺少 `v2/tasks-index.sqlite` 的 CLI-only 数据目录：完整性检查与删除流程仅在索引库存在时才纳入它，缺失时可正常浏览与删除（跳过索引备份与清理并给出警告）。
- 设置页新增“无法解析的会话行”运行时开关（默认关闭）：开启后，若数据库中存在损坏或无法解析的会话行，将在会话列表顶部以警告横幅列出对应 `rowid` 与原因。
### 变更
- README（中/英）重新定位：ZCode 已在「已归档的会话」页内置删除乃至全部永久删除，旧的"官方只有归档"表述不再属实。新介绍如实说明官方能力，并阐述本工具的独立价值——独立解耦（不依赖运行中的 ZCode）、子会话树与状态细节（官方列表只显示根会话）、删除计划预览、备份/校验/自动恢复、残影条目清理。
- 加固三处（目前均无已知触发路径）：打开外部链接时 URL 以带引号的单一参数交给 `cmd`，且只允许 `cmd` 不会当作语法或变量展开的字符；会话 ID 只有是“单个普通名字”时才会拼成磁盘路径，并明确排除 `exec/` 下所有会话共用的 `bash-startup` 与 `shell-snapshots`；目录大小统计增加深度上限。
### 修复
- 设置页「删除安全阈值」的单位选不了：下拉框的切换事件误接在"按已保存值重绘表单"的函数上，一选就被弹回原单位；且数值按切换前的单位保存——选「天」填 7，存下的是 7 小时。现改为切换时保持时长不变并换算数值（1 小时 → 0.04166667 天，7 天 = 10080 分钟）；1 分钟 ~ 365 天全范围内任意切换后保存，结果与切换前完全一致。
- ZCode 进程探测改在后台线程执行，并且只读取进程名与 PID：原先每次轮询都在界面线程上收集所有进程的详细信息，实测每次约 64 ms 的卡顿，现在约 8 ms。
- ZCode 运行期间的数据库备份改为 SQLite 一致性快照（备份 API）。原先分别拷贝主文件与 -wal：若两次读取之间 ZCode 恰好完成 checkpoint 并重置 WAL，备份会撕裂或静默缺少已提交的行，而完整性检查仍然显示正常。快照按构造只对应一个已提交的状态，备份过程也不再对实时库做 checkpoint。代价是 231 MB 的库每次备份约 0.9 s（整文件拷贝约 0.1 s）。
- 受限模式的闲置判定与“查看”详情现在能读取 REAL 类型的时间戳（部分数据会把毫秒存成浮点）。原先这类行在闲置判定里被静默丢弃，会话因此被当作“自 1970 年起一直闲置”而放行；详情视图则直接报错。
- 受限模式的判定与列表、帮助文案对齐：闲置时间取正文 `time_updated` 与索引 `updated_at` 中较新者（原实现只要存在正文行就忽略索引时间）；CLI 侧软删除（正文 `time_deleted`）与索引软删除同样算作“已删除”（原先列表显示可删、后端却拒绝）；判定所用的同一时间戳以 `freshnessMs` 下发，列表的置灰与后端一致；备份完成后、真正删除前再判定一次，ZCode 在备份期间启动或触碰会话不会被漏判；仅通过 `session_task_link` 关联的子会话在列表中归到其父会话之下，与级联范围一致。
- 索引清理失败不再中断删除：正文与文件删完之后，若索引库无法写入（只读、被占用超过等待时间等），原先直接报错并跳过后续校验，备份位置和“已删除的内容”都不告知。现在作为结果中的警告呈现，完整性校验照常执行。另外，删除在进程内串行执行，两次删除不会交错进行备份与校验。
- 删除执行期间进入忙状态：行内“删除”、“删除选中”与刷新按钮禁用，工具栏显示“正在删除…”，无法再次发起删除（原先确认框一关闭，窗口看起来毫无反应，可以并发触发第二次删除）。删除失败后也会重新加载列表，不再显示磁盘上已经不存在的会话；扫描失败时清空残留的勾选。
- 删除结果对话框如实报告回滚：完整性校验失败并自动恢复成功时，原先显示“删除完成”、在红色提示框里写“完整性校验通过”，还列出已被恢复回去的行数。现在标题为“删除未生效：已从备份恢复”，不再显示删除统计，恢复日志可展开查看；恢复后仍未通过校验时会显示具体错误；“自动恢复失败”的提示不再以绿色呈现，“删除失败”的标题有了警示色。
- 英文界面每行的“删除”按钮显示不出来：操作列固定为 116px，而英文的 View + Delete 需要约 105.5px，超出 96px 的内容区，被裁成省略号（中文恰好放得下）。操作列加宽到 132px，中英文在最小窗口宽度下都完整显示（在 WebView2 引擎中实测）。
- 受限模式下的表头全选：列表里有不可删除的会话时，点表头复选框后它总是弹回未勾选状态，再点也无法取消，只能逐行手动取消。现在表头只针对可操作的行：全选后显示勾选、再点即清除，部分勾选时显示半选状态；手动勾选单行时表头也会同步刷新。
- 启动时不再闪一下浅色主题和英文界面：主题与语言现在来自一次轻量的设置读取，先于耗时的状态加载（其中包含对两个数据库的完整性检查，实测约 0.7 秒）应用。启动流程原先还会把状态请求发两次，现在只发一次。
- 兼容性检查补齐索引库一侧：索引清理会触碰的每张表（存在时）都必须带有对应的会话 / 任务 ID 列，结构漂移时在开头就拒绝并指明是哪张表，而不是删到一半才报错。受限模式的自动化引用检查改为出错即拒绝：原先任何读取错误都被吞掉、等同于“没有自动化”。
- 级联删除补齐两处引用：任务分组视图的排序记录（索引库 `task_group_view_node_orders`，任务节点以“[工作区, 任务 ID]”的 JSON 复合键存放），以及工作流活动里指向派生子会话的 `child_session_id`（与 `dwf_actor` 同样的并集处理）。兼容性检查同步校验前者的两列。只读核验：新谓词在真实索引库上对 102 个任务的命中数与实际存在的排序行逐一吻合。
- 设置更可靠：保存备份目录时当场校验——相对路径被拒绝，目录创建失败会直接报错，不再先显示“已保存”、等到下次删除才失败；从资源管理器“复制为路径”得到的带引号路径可以直接粘贴；设置文件改为原子写入，写入失败会提示，无法解析的旧文件保留为 `settings.json.corrupt`，而不是被默认值悄悄覆盖。保存备份目录也不再清空数据目录与阈值输入框里尚未保存的内容。
- 文案与国际化补缺：补上两个没有译文的错误码（原先界面直接显示 `err.no_dir` 这样的键名）；切换语言后轮询间隔下拉框随之更新；英文页脚“1 sessions”改为“1 session”；数据库文件缺失时的横幅改为如实说明（原先显示“完整性检查未通过，可尝试从备份恢复”）；因格式或完整性问题无法删除时，提示给出真实原因，而不是一律归咎于受限模式并写死“1 小时”；版本说明里跨行的英文条目合并回所属条目，不再拆成一串碎片段落；路径输入框恢复右键菜单（可右键粘贴），其它区域仍禁用；标记的悬浮提示去掉早已不对应的字母前缀。
- 界面细节：阈值数字输入框套用主题样式（原先在深色 / 高对比度主题下是白底黑字的浏览器默认样式，还带有不跟随主题的步进按钮）；错误提示不再 6 秒后自动消失，而是保留到点击或按 Esc 关闭——受限模式下被拒绝的会话清单、兼容性问题等多行信息此前来不及看完；详情对话框只采纳最后一次点击的会话（先点 A 再点 B 时，A 的慢响应不会覆盖 B）；消息片段为 `null` 等异常数据时不再让“查看”整体报错。
<!-- en -->
**Verified against ZCode V4.1.2 (2026-12-02):** `cli/db/db.sqlite` (26 tables) and `v2/tasks-index.sqlite` (17 tables) introduce no uncovered session-linked tables or breaking column changes; fully compatible.
### Added
- Support CLI-only data directories without `v2/tasks-index.sqlite`: integrity checks and deletion only include the tasks index when the file is present, allowing both listing and deletion (with a warning that index cleanup was skipped).
- Settings: added a runtime toggle (off by default) to show a warning banner listing any corrupt/unparseable session rows (with `rowid`) skipped during loading.
### Changed
- README (zh/en) repositioned: ZCode now ships native deletion on the "Archived sessions"
  page, so the old "ZCode only offers archiving" pitch was no longer true. The new intro
  states the built-in capability honestly and explains what this tool still uniquely
  offers — standalone & decoupled (no running ZCode required), the sub-session tree with
  status detail (the desktop list shows roots only), deletion plan preview,
  backup/verify/auto-restore, and ghost-entry cleanup.
- Hardening in three places (no known trigger for any of them today): a URL handed to the shell goes to `cmd` as one quoted argument and may only consist of characters cmd cannot read as syntax or variable expansion; a session id is turned into disk paths only when it is a single plain name, with the shared `bash-startup` and `shell-snapshots` folders under `exec/` excluded explicitly; the directory walk used for sizing is depth-limited.
### Fixed
- Settings → "Delete safety threshold": the unit dropdown could not be changed. Its `change` event was wired to the function that redraws the form from the SAVED minutes, so every pick snapped straight back — and the number was then saved in the previous unit: picking "days" and typing 7 stored 7 hours. Switching the unit now keeps the duration and re-expresses the value (1 h → 0.04166667 d, 7 days = 10080 minutes); across the whole 1 minute – 365 day range, switching units and saving always stores the same duration as before the switch.
- The ZCode process probe runs on a background thread and only reads process names and pids. It used to collect every process detail on the UI thread at each poll — measured ~64 ms stall per poll, now ~8 ms.
- Database backups taken while ZCode runs are now consistent SQLite snapshots (online backup API). The main file and the -wal sidecar used to be read separately: when ZCode completed a checkpoint and reset the WAL between the two reads, the backup was torn or silently short of committed rows while `integrity_check` still said ok. A snapshot is one committed state by construction, and backing up no longer checkpoints the live database. It costs ~0.9 s per backup of a 231 MB database (a file copy took ~0.1 s).
- The limited-mode idle check and the detail view now read REAL-typed timestamps (some data stores epoch-ms as floats). Such a row used to be dropped silently by the idle check, which made the session look idle since 1970 and let it through; the detail view failed outright.
- Limited mode now matches what the list and the help text promise. Idleness is judged on the newer of the content `time_updated` and the index `updated_at` (the index time was ignored whenever a content row existed); a CLI-side soft delete (content `time_deleted`) counts like an index soft delete (the list offered the row, the backend refused it); the list receives the same timestamp as `freshnessMs`, so greyed-out rows match the backend; the policy is evaluated again after the backup and right before anything is removed, so ZCode starting or touching a session during a long backup cannot slip through; sub-agent sessions linked only through `session_task_link` are listed under their parent, as the cascade treats them.
- An index-cleanup failure no longer aborts the delete. The tasks index is cleaned last, after the content and the files are gone; when it could not be written (read-only, locked longer than the busy timeout) the run used to return an error that skipped the integrity check and told the user neither the backup location nor what had already been removed. It is now a warning in the result and the integrity check still runs. Deletes are also serialized inside the process, so two of them never interleave their backup and verify steps.
- A running deletion now puts the window into a busy state: the per-row Delete, Delete selected and Refresh controls are disabled, the toolbar shows "Deleting…", and no second deletion can be started (the confirm dialog used to close at once and leave the window looking idle, so a second delete could run concurrently). The list is also reloaded after a failed deletion instead of still showing sessions that are gone from disk, and a failed scan clears the stale selection.
- The result dialog reports a rollback as what it is. When the integrity check failed and the automatic restore succeeded, it showed "Deletion complete", an "integrity check passed" line inside the red warning box and the statistics of rows that had just been put back. The title is now "Deletion rolled back: restored from backup", the deletion statistics are dropped, the restore log is expandable, a restore that still leaves the database failing shows its errors, the "automatic restore failed" line is no longer rendered in green, and the "Deletion failed" title actually gets the danger colour.
- In the English UI the per-row Delete button was not visible: the Actions column is fixed at 116px and "View" + "Delete" need ~105.5px of its 96px content box, so Delete was clipped to an ellipsis (Chinese just fits). The column is now 132px; both languages show both buttons down to the minimum window width (measured in the WebView2 engine).
- Header select-all in limited mode: with non-deletable rows in the list the header checkbox snapped back to unchecked after selecting, and the next click re-selected instead of clearing - rows had to be unticked one by one. It now speaks for the rows it can act on: checked after select-all, cleared by the next click, indeterminate when only some are chosen, and it follows manual row ticks too.
- No more flash of the light theme and English chrome at launch: the theme and language now come from a cheap settings read that is applied before the slow state load (which includes the integrity check of both databases, ~0.7 s measured). The boot sequence also used to request the state twice; it now does once.
- The compatibility check now covers the tasks-index side too: every table the index cleanup binds an id to must carry that column (when the table is present), so schema drift is refused up front with the table named instead of failing halfway through a delete. Limited mode's automation-reference check fails closed: every read error used to be swallowed and meant "no automations".
- The cascade now reaches two more references: the task-group view's sort hints (index `task_group_view_node_orders`, where a task node is keyed by the JSON pair [workspace, task_id]) and workflow activities naming the spawned child session via `child_session_id` (the same union dwf_actor already gets). The compatibility check validates the former's two columns. Verified read-only on the live index: for all 102 tasks the new predicate matches exactly the hint rows that exist.
- Settings are more reliable. The backup location is validated when it is saved: a relative path is refused and a directory that cannot be created is an error on the spot, instead of "Saved" followed by a failure at the next deletion. A path pasted from Explorer's "Copy as path" (quotes included) now works as is. The settings file is written atomically, a failed write is reported, and an unreadable one is kept as `settings.json.corrupt` rather than silently replaced by the defaults. Saving the backup location no longer discards what was typed into the data-directory and threshold fields.
- Wording and i18n gaps: two error codes that had no text (the UI showed raw keys such as `err.no_dir`); the polling-interval select now follows a language switch; the English footer says "1 session"; the banner for a missing database file says what is actually wrong (it used to claim a failed integrity check and suggest a restore); when deleting is blocked by the format or an integrity problem, the message gives that reason instead of blaming limited mode with a hard-coded 1 hour; wrapped bullets in the English release notes stay with their item instead of turning into a trail of detached fragments; the context menu is back inside text fields (right-click Paste) while staying disabled everywhere else; chip tooltips lose their stale letter prefixes.
- UI details: the threshold number input follows the theme (it was the browser's default white box with black Arial text in the dark and high-contrast themes, plus spin buttons that ignored the theme); error toasts no longer vanish after six seconds but stay until clicked or dismissed with Escape - a multi-line list of refused sessions or compatibility problems could not be read in time; the detail dialog only honours the newest "View" click (a slow answer for A no longer overwrites the dialog after B was clicked); a message part that is not an object (a bare JSON null) no longer makes "View" fail.

## [1.6.1] - 2026-11-13
<!-- zh -->
**基于 ZCode 3.18.2（桌面 3.18.2.10443 / 引擎 0.17.1 / 实测 2026-11-13）验证会话管理功能。** 本次 ZCode 启动时应用了 `0025_session_permanent_deletion` 迁移（ZCode 原生永久删除功能上线），数据库出现三张 zsm 未覆盖的会话关联表，已全部适配。
### 修复
- 删除级联适配 ZCode 3.18.2 新增的两张内容库表：
  - `session_purge`（原生永久删除的任务队列，按 `session_id` 关联）：zsm 硬删会话时同步清掉队列行，不去猜测其 `state` 状态机——若 ZCode 已入队清除任务而 zsm 先行删净内容，最终态正是清除任务想要的结局。
  - `session_runtime_presence`（存活会话的进程登记表，按 `session_id` 关联）：残留的 presence 行会让 ZCode 误以为仍有活进程占用该会话，随会话一并清除。
- 索引清理适配 ZCode 3.18.2 新增的 `task_purge` 表（`session_purge` 的索引侧对应物，按 `task_id` 关联）：随 `tasks` 行同步清除。
- 兼容性检查对上述三表按"存在即校验 `session_id`/`task_id` 列"把关；实测确认 3.18.2 下 `tasks.worktree_root`（3.18.0）等纯增量列不影响现有读取。
<!-- en -->
### Fixed
- the deletion cascade covers two content-db tables added in ZCode 3.18.2:
  - `session_purge` (the native permanent-deletion job queue, keyed by `session_id`):
    zsm removes the queue rows with the session instead of guessing the `state`
    machine — if ZCode had enqueued a purge and zsm wipes the content first, the
    end state is exactly what the purge wanted.
  - `session_runtime_presence` (live-session process registry, keyed by
    `session_id`): a stale presence row would make ZCode think a live process
    still owns the deleted session; it goes with the session.
- index cleanup covers `task_purge` (added in ZCode 3.18.2, the index-side
  companion of `session_purge`, keyed by `task_id`): removed with the `tasks` row.
- the compatibility check gates all three tables as "present ⇒ must carry the
  session/task id column"; verified that purely additive columns such as
  `tasks.worktree_root` (3.18.0) do not affect existing reads.

## [1.6.0] - 2026-11-03
<!-- zh -->
**基于 ZCode 3.17.2（桌面 3.17.2.9661 / 实测 2026-11-03）验证会话管理功能。** 工具回归纯会话管理。
### 移除
- **隐私清理选项卡及其全部后端**（zsm-core::privacy、5 个 Tauri 命令、隐私报告与 CSV 导出、上传相关开关加固）：ZCode 已移除 2026-09 曝光的工作区打包上传行为，该功能失去针对目标，而追逐 ZCode 每个版本目录布局的持续维护成本不成比例。工具回归会话管理主线；`v2\checkpoints\`、遥测标识、日志等非会话数据今后不再由本工具处理。
### 修复
- 删除级联适配 ZCode 3.16.3 新增的 `session_task_link` 表（子代理运行登记的父子会话边）：此前树展开只走 `session.parent_id`，仅通过该表登记的子会话会在删除父会话时被遗漏为孤儿；现在 `session_task_link` 边与 `parent_id` 并列为子会话发现来源，兼容性检查也会对该表的列形状把关（不符即拒绝操作）。
- 索引清理适配 ZCode 3.17.2 新增的 `session_creation_commands` 表（每会话的创建命令记录，`session_id` 与 `task_id` 同一 id 空间）：删除会话时同步清理，避免残留孤儿行。
<!-- en -->
### Removed
- **the Privacy cleaner tab and its entire backend** (`zsm-core::privacy`, five Tauri
  commands, the upload-evidence report with CSV export, and the upload-switch hardening):
  ZCode has removed the workspace-packaging upload behavior exposed in 2026-09, so the
  feature lost its target while the cost of chasing every ZCode release's directory
  layout stayed. The tool is a pure session manager again; non-session data such as
  `v2\checkpoints\`, telemetry ids and logs is no longer handled here.
### Fixed
- the deletion cascade now covers `session_task_link` (added in ZCode 3.16.3, holding the
  parent/child edges that sub-agent runs register): tree expansion previously followed only
  `session.parent_id`, so a child registered solely through the link table would have been
  stranded as an orphan when its parent was deleted. Link edges now sit beside `parent_id`
  as a child-discovery source, and the compatibility check gates the table's column shape
  (operations are refused on a drifted layout).
- index cleanup covers `session_creation_commands` (added in ZCode 3.17.2, a per-session
  creation-command log whose `session_id` shares the `task_id` id space): the rows are now
  removed together with the session instead of lingering as orphans.

## [1.5.0] - 2026-10-20
<!-- zh -->
**基于 ZCode 3.16.2（桌面 3.16.2.8769 / 引擎 0.16.9）实测验证。** 3.15.3 → 3.16.2 的两批数据库迁移（db.sqlite 0023–0024、tasks-index 0004/0006）引入了软删标志、迁移备份与新索引表，本次全部适配，并清理内部历史包袱。
### 新增
- 适配 ZCode 3.16.2 的本地数据结构变更：
  - 索引清理新增 `task_group_admissions`（按 `task_id` 关联会话，3.16.2 新表），删除会话时同步清理，此前会残留孤儿行。
  - “已删除”标志现在合并三处软删记录：索引 `tasks.deleted`（3.15+）、索引 `tasks.cli_deleted`（CLI 侧同步，3.16.2+）、正文 `session.time_deleted`（3.16.2+）；旧版缺列均按未删除容错。
  - 隐私清理新增 **数据库迁移备份** 类别（`backup\`，3.16.2 起 ZCode 升级数据库前自动留存的受影响表副本）：保留已删会话的标题 / 路径等元数据（不含对话正文），同时是迁移失败时的回滚依据——默认不勾选，确认弹窗有专门警告。
- 列表徽标增加悬停提示（tooltips），说明每个标记的含义与数据来源。
### 优化
- 重构删除级联：`plan_delete`（预览计数）与 `delete_content`（实际删除）此前是逐表平行维护的两份逻辑，本次合并为单一来源的级联步骤表，杜绝“改一处漏一处”（`task_group_admissions` 缺口正源于此结构）。
- 清理死代码：移除 `list_sessions` 的无用 `seen` 集合、`plan_delete` 的无用 `known` 集合与 `execute_delete` 的占位 `let _ = &mut warnings`；孤立无引用的 `badge.*.tip` 文案键改为 `badge.tip.*` 并真正接入徽标悬停提示。
<!-- en -->
### Added
- Compatible with the local data changes of ZCode 3.16.2 (desktop 3.16.2.8769 /
  engine 0.16.9; verified 2026-10-20):
  - index cleanup now also clears `task_group_admissions` (task_id-linked, new
    in 3.16.2) — previously left orphaned rows behind.
  - the "deleted" flag now unions all three soft-delete markers: index
    `tasks.deleted` (3.15+), index `tasks.cli_deleted` (CLI-side sync,
    3.16.2+) and content `session.time_deleted` (3.16.2+); missing columns
    in older layouts degrade to "not deleted".
  - new privacy-cleaner category **Database migration backups** (`backup\`,
    table copies ZCode takes before upgrading a database since 3.16.2): they
    retain metadata of deleted sessions (titles/paths, no conversation
    bodies) and double as the migration rollback copy — off by default with
    a dedicated warning in the confirm dialog.
  - list badges gained hover tooltips explaining each flag and its source.
### Changed
- refactored the deletion cascade: `plan_delete` (preview counts) and
  `delete_content` (actual deletes) were two hand-maintained parallel copies;
  both now build from one cascade-step table so they can never drift apart
  again (the `task_group_admissions` gap came from exactly that structure).
- dead code removed: the unused `seen` set in `list_sessions`, unused `known`
  set in `plan_delete` and the placeholder `let _ = &mut warnings`; the
  orphaned `badge.*.tip` i18n keys became `badge.tip.*` and are now actually
  wired to badge hover tooltips.

## [1.4.1] - 2026-10-15
<!-- zh -->
### 新增
- 适配 ZCode 桌面版 3.15.3（2026-10 实测验证；上一适配版本为 3.11.2）。3.11.2 → 3.15.3 间数据库迁移（0020–0022）均为加列，核心结构未变，本次补齐两处行为差异：
  - **会话“已删除”状态**：tasks-index 新增 `tasks.deleted` 软删标志。会话列表现在读取并显示该状态（新增“已删除”徽标与筛选，ZCode 界面不再显示这些会话）；受限模式（ZCode 运行中）下“已在 ZCode 中删除”的会话与已归档会话同等对待，可直接删除；对没有该列的旧版数据目录保持容错（按未删除处理）。
  - **隐私清理新增“会话可视化片段”类别**：`v2\visualizations\` 下按会话生成的 HTML 片段（Gen UI 卡片，内容源自会话对话）。其目录名为不可还原的哈希、无法映射回会话 ID，ZCode 删除会话时也不会清理它们，故纳入隐私清理统一处理。
<!-- en -->
### Added
- Compatible with the ZCode 3.15.3 desktop release (verified 2026-10; the
  previously verified release was 3.11.2). The 3.11.2 → 3.15.3 database
  migrations (0020–0022) only add columns, so the core layout is unchanged —
  this release closes two behavioural gaps:
  - **Session "deleted" state**: the tasks index gained a `tasks.deleted`
    soft-delete flag. The session list now reads and shows it (new "Deleted"
    badge and filter; the ZCode UI hides these sessions). In limited mode
    (while ZCode runs), sessions already deleted in ZCode are treated like
    archived ones and can be deleted directly. Directories without that
    column (older ZCode) degrade gracefully to "not deleted".
  - **New privacy-cleaner category "Session visualization fragments"**: the
    per-session HTML fragments under `v2\visualizations\` (Gen UI cards
    derived from conversation content). Their directory names are
    irreversible hashes that cannot be mapped back to session ids, and ZCode
    does not remove them when deleting a session, so the privacy cleaner now
    handles them.

## [1.4.0] - 2026-09-18
<!-- zh -->
### 新增
- 新增第二个选项卡 **隐私清理**：盘点并清理 ZCode 保存在会话数据库之外的用户数据。背景：2026-09-18 曝光 ZCode 的“代码库索引 / Repo Wiki”功能会把整个工作区（含全量 `.git` 历史）打包加密上传云端（智谱已致歉称修复）。本功能清理的是本地痕迹。
  - 可清理类别（可勾选，支持按类别展示大小 / 文件数 / 涉及路径）：工作区快照记录（`v2\checkpoints\`）、遥测设备标识（`telemetry-state.json`、`zcode-data-size-telemetry.json`、`rum-electron-store\`）、桌面日志（`v2\logs\`）、CLI 日志（`cli\log\`）、崩溃转储（`v2\crash\`）、内置浏览器档案（`%APPDATA%\ZCode\session\`，默认不勾选、清理后需重新登录）、最近项目记录（仅清空 `v2\setting.json` 的 `recentProjects` / `lastWorkspaceSession`，其余键保留）、更新缓存（`@zcodedesktop-updater\`）、智能体长期记忆（`cli\memories\`，默认不勾选）。
  - 清理目录类数据时保留目录本身只删内容；ZCode 运行中一律拒绝执行（与删除会话同一守卫）；缓存 / 日志不创建备份。
  - **上传相关开关加固**：把 `v2\setting.json` 中的 `optimizeAgentExperienceEnabled` / `repoSnapshotIndexingEnabled` / `instantGrepIndexingEnabled` 读写展示并支持一键强制关闭（需退出 ZCode 后写入）。
  - **隐私报告**：弹窗 + 表格展示“哪些工作区 / 文件被打包上传过”——快照时间、工作区与加密包大小、manifest 文件总数与 `.git` 文件数、服务器是否已接受、失败重试次数、额外配置文件，以及每个工作区的完整打包文件清单；支持保存为 CSV（UTF-8 带 BOM，Excel 可直接打开）。
### 修复
- 隐私清理页的警告横幅与会话列表页样式一致（紧贴选项卡栏下边界、全窗口宽度）。
- 隐私清理页在窗口较小时出现垂直滚动条（横幅固定、面板区域滚动）。
- 隐私清理的保守性加固：清理范围仅限会话数据库之外的数据，完全不读写 `db.sqlite` / `tasks-index.sqlite` 与 rollout / exec / artifacts 等会话磁盘数据；数据目录必须先通过 ZCode 结构校验（含 `cli/db/db.sqlite` 或 `v2/tasks-index.sqlite`）才会纳入清理，配置错误时宁可不清；清理类别按白名单过滤，任何未知标识符都不会被当作路径处理。帮助与关于页补充隐私清理 / 隐私报告的说明。
<!-- en -->
### Added
- New second tab **Privacy**: inventories and cleans the user data ZCode keeps
  outside the session databases. Context: on 2026-09-18 ZCode was reported to
  package and upload whole workspaces (including the full `.git` history) via
  its "repo indexing / Repo Wiki" feature; Zhipu apologized and claims it is
  fixed. This feature cleans the local traces.
  - Selectable categories with size / file count / locations: workspace
    snapshot records (`v2\checkpoints\`), telemetry device ids
    (`telemetry-state.json`, `zcode-data-size-telemetry.json`,
    `rum-electron-store\`), desktop logs (`v2\logs\`), CLI logs (`cli\log\`),
    crash dumps (`v2\crash\`), embedded browser profile
    (`%APPDATA%\ZCode\session\`; unchecked by default, logs you out), the
    recent-project list (clears only `recentProjects` / `lastWorkspaceSession`
    in `v2\setting.json`, other keys preserved), the updater cache
    (`@zcodedesktop-updater\`) and the agent long-term memory
    (`cli\memories\`, unchecked by default).
  - Directory targets keep the folder shell and remove only the contents;
    cleaning is refused while ZCode runs (same guard as session deletion);
    caches / logs are deleted without a backup.
  - **Upload-related switches (hardening)**: shows and force-disables
    `optimizeAgentExperienceEnabled` / `repoSnapshotIndexingEnabled` /
    `instantGrepIndexingEnabled` in `v2\setting.json` (write requires ZCode
    to be closed).
  - **Privacy report**: dialog + table showing which workspaces / files were
    packaged for upload — snapshot time, workspace and encrypted sizes,
    manifest file counts incl. `.git` files, server-accepted flag, failed
    retry counts, extra config files, plus the full packaged file list per
    workspace; exportable as CSV (UTF-8 with BOM, opens in Excel).
### Fixed
- The Privacy tab's warning banner now matches the Sessions tab (flush
  against the tab-bar bottom edge, full window width).
- The Privacy tab gets a vertical scrollbar when the window is small (the
  banner stays pinned; the panel column scrolls).

## [1.3.1] - 2026-09-17
<!-- zh -->
### 修复
- 适配 ZCode 桌面版 3.11.2（内置引擎 0.16.5，数据库迁移 `0019_dwf_journal`）的本地数据结构变更：`db.sqlite` 新增了多智能体工作流日志表 `dwf_run` / `dwf_actor` / `dwf_node` / `dwf_event`，删除会话时现在会同步清理关联数据（经 `dwf_run.parent_session_id` 与 `dwf_actor.session_id` 级联），此前会残留孤儿行；兼容性校验也会检查这些表的关联列。
- tasks-index 中三张表追加的 `model_selection` 列为纯增量变化，读写不受影响，无需额外适配。
<!-- en -->
### Fixed
- Compatible with the ZCode 3.11.2 desktop release (bundled engine 0.16.5,
  db migration `0019_dwf_journal`): `db.sqlite` gained the workflow-journal
  tables `dwf_run` / `dwf_actor` / `dwf_node` / `dwf_event`.
  Deleting a session now cascades into them (via `dwf_run.parent_session_id` and
  `dwf_actor.session_id`); previously orphan rows would be left behind once the
  feature is used. The compatibility check now validates their link columns too.
- The appended `model_selection` columns in three tasks-index tables are additive
  and need no adaptation.

## [1.3.0] - 2026-09-15
<!-- zh -->
### 调整
- 状态横幅紧贴选项卡栏边界显示，且仅在会话列表页出现。
- 帮助改为独立选项卡（原弹窗）。
- 设置页去除冗余标题，卡片更紧凑。
- 会话表格改为混合列宽（纯 CSS）：勾选 / 标记 / 更新时间 / 消息 / 占用 / 操作列按内容固定宽度，标题与项目列平分剩余空间随窗口伸缩；表头居中、排序箭头固定于列右缘；任何窗口宽度下都不出现水平滚动条。
### 修复
- 滚动表格时整行表头固定在顶部（此前仅"标记""操作"两列残留、其余表头随内容滚走——排序箭头的 relative 定位覆盖了表头的 sticky）。
- 同时持有多个标记（如"置顶"+"子会话"）的会话现在显示全部标记（此前标记列过窄导致第二个标记被静默裁剪）。
- 表头列间分割线在首次打开时即显示（此前仅在点击排序后出现）。
- 版本说明支持渲染行内 markdown（粗体与行内代码）。
- 禁用窗口右键菜单（WebView2 默认菜单在本应用无实际用途）。
<!-- en -->
### Changed
- Banners render flush against the tab bar and only on the sessions view; Help became a
  full-window tab; the Settings page lost its redundant title and uses compact cards.
- The sessions table now uses hybrid column widths (pure CSS): checkbox / badges /
  updated / messages / size / actions are fixed to their content, while title and project
  share the remaining space and flex with the window; headers are centered with the sort
  arrow pinned to each column's right edge; no horizontal scrollbar at any window size.
### Fixed
- The whole header row stays pinned while scrolling (previously only the 标记/操作
  cells stuck — the sort arrow's relative positioning had overridden the headers'
  sticky on sortable columns).
- Sessions holding several badges (e.g. 置顶 + 子会话) show all of them (the badges
  column was too narrow, silently clipping the second chip).
- Header separators are visible immediately on launch (previously they only appeared
  after clicking a header).
- Release notes render inline markdown (bold and inline code).
- The WebView2 default context menu is disabled.

## [1.2.0] - 2026-09-14
<!-- zh -->
**安全体系全面上线，界面细节打磨，依赖全面升级。**

### 新增
- 安全扫描体系：CodeQL 静态分析（每次推送 / PR / 每周定时）、Secret scanning 与推送保护、依赖审查（PR 引入漏洞依赖时检查失败）。
- 依赖自动更新：Dependabot 每周检查 Cargo 与 GitHub Actions 依赖。
- PR / Issue 模板：PR 自查清单（测试、构建、三主题、双语）与标准化 Issue 表单。
- 帮助改为独立选项卡，全文窗口展示说明文字。

### 调整
- 状态横幅仅在会话列表页显示。
- 设置页去除冗余标题，卡片更紧凑；空状态提示不再占用纵向空间。
- 依赖升级：rusqlite 0.40（含新版 SQLite）、sysinfo 0.39、thiserror 2、dirs 6 及 GitHub Actions 组件更新。
- README：标题统一为中文名、透明底三主题层叠主图（中英双语页面各自配图）。

### 修复
- 适配 sysinfo 0.39 的 OsStr API（进程探测已经运行时验证）。
- 工作流补全 GITHUB_TOKEN 最小权限声明。
<!-- en -->
**Security tooling across the board, UI polish, and dependency upgrades.**

### Added
- Security scanning: CodeQL static analysis (every push / PR / weekly), secret scanning
  with push protection, and dependency review that fails PRs introducing vulnerable packages.
- Automatic dependency updates: Dependabot checks Cargo and GitHub Actions dependencies weekly.
- PR / Issue templates: a self-check list (tests, build, three themes, both languages) and
  structured issue forms.
- Help moved to a dedicated full-window tab.

### Changed
- Status banners render on the sessions view only.
- The Settings page dropped its redundant title and uses compact cards; empty status lines
  no longer reserve vertical space.
- Dependency upgrades: rusqlite 0.40 (with a newer SQLite), sysinfo 0.39, thiserror 2,
  dirs 6, plus GitHub Actions component updates.
- README: unified Chinese naming and a transparent three-theme cascade hero image
  (per-language screenshots).

### Fixed
- Adapted to the sysinfo 0.39 OsStr API (process probe verified at runtime).
- CI workflow now declares minimal GITHUB_TOKEN permissions.

## [1.1.0] - 2026-09-13
<!-- zh -->
**界面与信息架构二次改版，删除流程的可控性进一步增强。**

### 新增
- 备份保存位置可在设置中修改（或一键恢复默认的 `zsm-backups\`）。
- 子会话在列表中树形缩进展示，任何排序下都保持父子相邻。
- 新增独立的"标记"列，以彩色文字芯片显示会话类型（已归档 / 置顶 / 子会话 / 残影），随界面语言切换。
- 列头点击排序（正序 / 逆序切换，带方向箭头），取代排序下拉框。
- 筛选扁平化为可组合的多选类别：使用中 / 已归档 / 置顶 / 子会话 / 残影，全不选即显示全部。
- 实时探测 ZCode 进程的启动 / 退出，受限模式横幅与删除门控自动同步，探测间隔可在设置中调整（1 ~ 30 秒）。
- 关于页改为"名片"式布局："版本说明"（解析内置 CHANGELOG，随界面语言切换）与"开源组件"（构建时经 cargo metadata 自动生成名称 / 版本 / 许可证表）以二级对话框呈现；GitHub 链接可点击跳转浏览器。

### 调整
- 顶栏按钮统一为文字样式并重排（中/EN、主题、帮助、关于）；主题改为弹层菜单，语言一键切换。
- 设置页随窗口自适应缩放、独立成页；会话表格填满视口，横向滚动条始终可见。
- 搜索仅匹配标题；所有输入框禁用 WebView2 表单自动填充。
- 帮助内容与当前界面同步更新；窗口标题随界面语言切换。
- README 全面改版：中英双语（中文默认）、虚构演示数据截图、三主题层叠主图。

### 修复
- 修复时间戳列以 REAL 类型存储时会话列表静默变为空的问题（现兼容整数 / 浮点并记录无法映射的行）。
- 修复切换语言后提示横幅与页脚计数不跟随的问题。
- 修复设置页未独立显示（被会话列表挤至下方）的问题。
- 修复保存删除阈值后前端状态错误导致操作失败的问题。
- 修复顶栏重复渲染与英文单位单复数（1 hour）等细节。
<!-- en -->
**Second major UI and information-architecture overhaul; deletion is even more controllable.**

### Added
- Configurable backup location: the backup directory can be changed in Settings
  (or reset to the default `zsm-backups\` next to the ZCode data directory).
- Child sessions are indented under their parent in a tree that survives any sorting.
- Dedicated badges column with full-text chips (archived / pinned / child / ghost) that follow the UI language.
- Column-header sorting with direction arrows replaces the sort dropdown.
- The filter is now a flat, combinable multi-select: in use / archived / pinned / child / ghost; nothing selected shows everything.
- ZCode process start / exit is detected live and the limited-mode banner and delete gating follow automatically; the polling interval is configurable in Settings (1 – 30 seconds).
- The About page is a centered card: "Release notes" (parsed from the bundled CHANGELOG, following the UI language) and "Open-source components" (a name / version / license table generated at build time via cargo metadata) open as sub-dialogs; the GitHub link opens the repository in the browser.

### Changed
- Uniform text buttons in the tab bar, reordered (中/EN, Theme, Help, About); the theme picker is a popover and the language toggles with one click.
- Settings panels scale with the window as a real full page; the sessions table fills the viewport so the horizontal scrollbar is always visible.
- Search matches titles only; WebView2 form autofill is disabled on all inputs.
- The Help content and the window title follow the current UI language.
- README overhaul: bilingual (Chinese default), fictional-data screenshots, a three-theme cascade hero image.

### Fixed
- Session lists silently emptying when timestamp columns were stored as REAL (integer / float are now both accepted and unmappable rows are logged).
- Banners and the footer count not following a language switch.
- The Settings page rendering below the session list instead of replacing it.
- A frontend state error after saving the delete threshold.
- A duplicated tab bar, English unit plurals ("1 hour") and other polish.

## [1.0.0] - 2026-09-13
<!-- zh -->
**首个完整版本。**

### 新增
- 会话扫描：自动定位 ZCode 数据目录（`~/.zcode`，可在设置中修改），列出全部会话的标题、项目、消息数、磁盘占用与归档 / 置顶 / 子会话 / 残影标记。
- 会话详情：只读消息流（用户 / 助手、思考过程、工具调用及输出）。
- 删除：单删与多选批量删除，两步确认并完整预览级联范围（子会话、索引残影、逐表行数、磁盘占用、备份位置）。
- 安全：删除前对两个数据库与全部会话文件做时间戳目录的简单拷贝备份；删除后执行 `PRAGMA integrity_check`，失败自动从本次备份恢复；数据库格式不符合预期时兼容性检查禁止一切操作。
- 受限模式：ZCode 运行时仅可删除已归档、闲置超过可配置阈值（默认 1 小时；1 分钟 ~ 365 天，支持分钟 / 小时 / 天）且未被启用中的自动化引用的会话。
- 关于（版本、发布说明、合规、作者）与帮助（用法、标记说明、恢复指引）对话框；窗口标题随语言切换；浅色 / 深色 / 高对比度三主题；中英双语界面。
<!-- en -->
First complete release.

### Added
- Session scanning: auto-locates the ZCode data directory (`~/.zcode`, overridable in Settings), lists all sessions with title, project, message count, disk usage and archive/pin/child/ghost badges.
- Session detail viewer: read-only message stream (user/assistant, reasoning, tool calls and outputs).
- Deletion: single or multi-select, two-step confirmation with a full cascade preview (children, index ghosts, per-table row counts, disk size, backup location).
- Safety: timestamped simple-copy backup of both databases and all session files before every deletion; `PRAGMA integrity_check` afterwards with automatic restore from the fresh backup on failure; a schema compatibility check blocks all operations on unexpected database formats.
- Limited mode: while ZCode is running, only archived sessions idle beyond a configurable threshold (default 1 hour; 1 minute – 365 days, minutes/hours/days units) and unreferenced by enabled automations can be deleted.
- About (version, release notes, compliance, author) and Help (usage, badge glossary, restore guide) dialogs; localized window title; light / dark / high-contrast themes; Chinese & English UI.
