# Sapphire / TravelSky 企业功能基线

本文件是后续上游同步的当前行为基线，替代 v1 的逐文件保护清单。采用最新 OpenCode 架构，在原生扩展点移植企业功能；允许重构或替换实现，不要求旧目录、Provider 层级或 runner 保持不变。新增产品行为仍以用户需求为准。

本次核对日期为 2026-12-18。源为 `dev` 的 `dbcbf8dc36`，包版本为 2.6.3。原 `dev-sapphire` 为 `3fecbc24dc`，上次合并 `f7cda191d5` 的第二父提交是 `101776024c`。发布标签对应 `af61279cc0`，与同步后的 dev 不同。后续同步须重新取证。参见 [迁移记录](migration-v2.md) 和 [合并技能](../.agents/skills/merge-sapphire/SKILL.md)。

## 2026-12-21 上游 2.6.6 合并

- 将官方 `dev` 的 `209043794a` 按正常语义合并接入；以原 Sapphire `a761e3cf78` 加工作流拆分提交为目标，`dbcbf8dc36` 为共同基线。保留上游 Web 延迟加载与原生 HTTP 同步路径，迁移原启动密码表单和仅限原生 Desktop 会话发送的上报归因标记。
- 锁文件保留企业依赖，Bun 1.4.4 冻结安装通过。根/Core/CLI 版本和上报 `toolVersion` 均为 2.6.6。
- Windows 和 Linux 在各自 Actions runner 内独立执行 Desktop 构建、从最终包解压验收和上传。验收失败不上传；Windows 保留免安装 ZIP / 安装器 / CLI，Linux 保留原归档和 CLI。不在 Mac 打包，不接入上游签名、发版或更新渠道。原生 Actions 产物和内网白屏仍待验证。

## 2026-12-21 解压包启动验收

- 本地合并 `cd8274aa02` 的父提交为 `e17c9d17f8` 和 `209043794a`，前一次合并 `b6431cd371` 的父提交为 `3fecbc24dc` 和 `dbcbf8dc36`。本次使用的 dev 快照与 `v2.6.6`（`bd15a6c20e`）各有 289 和 1 个独有提交。以下两次 Actions 运行都对应更早的 `a761e3cf78`（2.6.3）。
- [Windows x64](https://github.com/CrazyOctopusDan/opencode/actions/runs/50707330904/job/156480157747) 记录了默认渲染器首帧、输入就绪和本地服务认证成功，在缺少必需指针时未找到确认按钮，未上传 x64 Desktop。首帧标记不能判定内网机器的实际画面。
- x64 验收在解压包所在的非系统盘建立隔离副本、用户目录和临时目录。缺失便携引导目录、断盘等场景需要 CLI 的指定存储错误，以及 Desktop 自身的存储错误弹窗。检查进程、可见正文固定前缀和可用的确认按钮，点击后要求退出码恰好为 1。迁移失败和成功分别核对前缀，诊断不输出弹窗正文。不得使用安装版或旧环境的存储路径。
- [Linux](https://github.com/CrazyOctopusDan/opencode/actions/runs/50707330915) 两种架构在首次启动时退出 1，旧脚本未保留 stderr。[x64](https://github.com/actions/runner-images/releases/tag/ubuntu24%2F20261129.29) 和 [arm64](https://github.com/actions/runner-images/releases/tag/ubuntu24-arm64%2F20261213.212) 镜像的软件清单及任务安装记录均未列出 `libxkbcommon-x11-0`。[旧版](https://github.com/anomalyco/rune/blob/d8d023646447a5d64c9ee0eac125885314c74e19/crates/rune-window/src/unix/xkb/mod.rs#L246-L249) 和 [本版 Rune](https://github.com/anomalyco/rune/blob/8e65b9f28716b40580c1c02d84c0c8da70811205/crates/rune-window/src/unix/xkb/mod.rs#L246-L249) 的 X11 初始化都动态加载 `libxkbcommon-x11.so.0`，单看 ELF 导入和版本号会漏掉它。
- deb 和 rpm 声明该依赖，使用 tar.zst 或 AppImage 的 X11 主机也需提供此库。工作流在 Xvfb 下核对显示连接、首帧、输入就绪和认证服务，启动失败时保留最多 8 KiB 经筛选的日志。仍需原生运行验证修复效果。
- 在 `travelsky/pack` 执行 `python -m unittest -v test_smoke.py test_windows_storage.py`。归档摘要检查使用 Python 3.11 起提供的 `hashlib.file_digest`，两条工作流均选用 3.12。Windows 原生弹窗用例只在 Windows 运行。脚本测试不替代最终归档解压、真实迁移助手、重启和内网实机验收。

## 2026-12-24 原生弹窗验收

- [Windows x64 原生回归](https://github.com/CrazyOctopusDan/opencode/actions/runs/51524083182/job/159244620972) 中，`MessageBoxW(MB_OK)` 的唯一按钮控件 ID 为 2。控件 ID 和对话框返回值是两个不同的值。验收应核对受管进程、弹窗正文前缀和所有直属按钮，只有单个可用的确认按钮才可点击。原生用例仍要求 `MessageBoxW` 返回 `IDOK`，存储失败仍要求进程退出码为 1。带“取消”或“是/否”的多按钮窗口不得代为操作。

## 架构与认证边界

- 企业协议/状态接入当前 Schema → Core / Protocol → Server → Client / CLI / Rune 分层，依赖方向遵循根 `AGENTS.md`。Core 不直接读取进程环境；CLI 宿主解析配置，经 Server options 注入。独立嵌入 Core 时未配置的企业模式保持关闭。
- OpenCode 本地服务认证与 Tempo 公司认证相互独立。保留上游本地服务认证、Desktop 自动连接与恢复，不把公司 token 替换成本地服务密码。
- 企业凭据 integration ID 为 `travelsky-login`，模型 provider ID 为 `travelSky`。模型执行使用模型自己的 API key，不使用公司登录 token。
- 对外企业 API 位于 `/api/experimental/travelsky/status|login|logout`，客户端为 `client.experimental.travelsky.*`。公共 API 变更后先在 `packages/protocol` 执行 `bun run generate` 和 `bun run check:generated`，再从 `packages/client` 执行 `bun run generate`，核对 TS、Rust 和插件生成结果。

## 行为与当前代码入口

| 范围 | 行为要求 | 当前入口 |
| --- | --- | --- |
| Tempo 协议 | 登录使用 SM2，`auth/login` 请求保留 `username/enPasswd/plugin: OpenCode`；`llm/list` 保留 `plugin: open-code`。模型/上报使用同一配置主机和 `crowd.token_key` Cookie。支持 prod/dev/custom 主机及末尾 `/ai/data/api` 归一化。 | `packages/core/src/travelsky/api.ts`、`packages/cli/src/server-process.ts`、`packages/server/src/options.ts` |
| 登录状态 | 使用原生 Credential 持久化公司 token、用户名、主机与有效期。到期或明确的 Tempo 失效响应返回未登录；短暂网络失败不误判为凭据失效，不放开普通 provider。明确失效合同为 `success=false`、`code=401`（数字或字符串）及 `message` 以 `token校验失败，失败原因` 开头。 | `packages/core/src/travelsky/auth.ts`、`packages/core/src/travelsky/api.ts` |
| 模型授权 | 企业模式只暴露授权的 TravelSky provider/models。保持接口顺序。按 provider、原始模型和授权行 ID 生成选择键，缺少行 ID 时以端点补足。按同一授权行取 URL、key 和上下文限制，推理和上报始终使用原始 `model`。完整身份仍重复时排除冲突行，历史裸模型名仅在唯一匹配时可用。重新登录或刷新后，列表和实际执行都使用新配置，包括已经解析的模型路由。 | `packages/core/src/travelsky/models.ts`、`packages/core/src/plugin/provider/travelsky.ts` |
| 模型提示词 | DeepSeek/dsv4、Qwen/QwQ/Tongyi、GLM、MiniMax 的补充行为接入原生提示词，保留当前平台的 system/tool 合同。 | `packages/core/src/travelsky/prompt.ts`、`packages/core/src/travelsky/prompts/` |
| CLI | default/run/mini 执行前检查企业登录；复用有效凭据，交互登录支持重试/退出，非交互缺凭据给出可执行的提示。`auth login/logout` 使用企业 API；保留原生服务连接凭据。 | `packages/cli/src/travelsky.ts`、`packages/cli/src/commands/handlers/` |
| Rune 登录门禁 | 当前服务通过本地认证后检查公司状态。未登录隐藏主界面和快捷操作，失效、重连及切换服务时重新检查。未授权的远程服务和 Web 端不接收公司密码。 | `packages/desktop/apps/desktop/src/workspace/servers/travelsky.rs`、`shell/view/mod.rs`、`shell/input/keys.rs` |
| 登录界面与记住登录 | 账号、密码和提交按钮等宽。公司登录不引入扫码或配对。仅原生客户端向受保护的本地服务提交密码。选择记住后交由 Rune 系统凭据库按服务保存。不可用时提示，不写明文。退出时清除保存项。 | 同上，及 `packages/desktop/features/switcher/src/project/servers.rs` |
| 凭据隔离 | 通过通用凭据接口不可导出或注入公司令牌。模型列表不返回密钥，执行时按当前账号重取授权路由，含无会话生成。 | `packages/server/src/handlers/credential.ts`、`packages/core/src/model-resolver.ts` |
| 会话目录 | 主仓内显式子目录用于新会话，linked worktree 切回本地使用主仓，项目仍按仓库归组。核对选中模式、实际创建路径及失败时保留草稿。 | `packages/desktop/apps/desktop/src/workspace/lifecycle/start_location.rs`、`packages/desktop/crates/opencode-kit/src/project.rs` |
| 企业 API | Schema 定义登录/状态数据，Protocol 定义实验端点，Server 调用 Core 并保留本地认证。 | `packages/schema/src/travelsky.ts`、`packages/protocol/src/groups/travelsky.ts`、`packages/server/src/handlers/persistent-pty.ts`、`packages/server/src/routes.ts` |

## 完成上报

- 入口：`packages/core/src/travelsky/reporting.ts`、`metric.ts`、`auth.ts`，接入 `packages/core/src/session/runner/llm.ts`。遵循当前 Session 生命周期，不恢复旧内存循环。
- 完整助手回答完成后聚合回答文本，以最后助手消息 ID 去重；不在每个 LLM step、工具调用或中间文本分别上报生成结果。错误或未完成回答不作为正常完成结果。
- 文件统计采用最终差异，撤销的改动不重复累计。覆盖 Git 与非 Git 目录，工具元数据作为适用回退；临时快照不在用户目录创建 `.git` 或改写用户索引。行数为非负整数。
- `record/saveGeneration` 返回 qaid 且存在文件变化时，再调用 `record/addAdoption`。同主机、同 Cookie；网络超时或上报失败不阻塞正常会话完成。不把客户端去重描述为后端恰好一次交付保证。
- CLI/Desktop 分别使用 `opencode-cli` / `opencode-desktop`；共享服务时保留 prompt 的 Desktop 来源。`ideVersion`、`adoptedContent` 保持空字符串。
- 实际 payload 的 `toolVersion` 必须等于合入上游的发布短版本，与合并后根/Core/CLI 版本一致，最多 15 字符、不带开发后缀。当前为 2.6.6，以后随上游更新，不能固化。对应回归在 `packages/core/test/travelsky/metric.test.ts`。

## Windows / Linux 交付

上游已改用 Rust/Rune。保留上游 release 的仓库、触发者、分支、签名及发布目的地限制。两条 fork 工作流只在指定 fork 的 `dev-sapphire` 推送或手动触发，源码权限为只读，只上传构建产物。推送会触发构建，须单独获得授权。公司构建阻止 CLI 和桌面切换到公开更新源，并禁用从公网自动下载浏览器及 Office 引擎。其他显式联网操作仍需按场景检查。

| 目标 | 交付入口 | 验收重点 |
| --- | --- | --- |
| Windows CLI | `travelsky/pack/cli.sh windows` 后运行 `redist.ps1`，x64、x64-baseline、arm64 ZIP | 同目录的 `opencode.exe`、微软签名的 `vcruntime140.dll`、`opencode-portable` 和 `data/README.txt`。检查 PE 普通和延迟导入，尤其是内嵌 FFF、Iroh。 |
| Windows 桌面 | `windows.ps1` 包装 `apps/installer/scripts/package.ps1`，x64/arm64 解压 ZIP 及 setup | 运行 `win-unpacked/opencode-desktop.exe`。核对同次构建的 DLL、i18n、sidecar、版本文件、运行库、便携标记。setup 不加标记。 |
| Linux CLI | `travelsky/pack/cli.sh linux`，x64、x64-baseline、arm64 及对应 musl tar.gz | 核对架构、解释器、可执行权限、原生模块及各自运行库下限。 |
| Linux 桌面 | `linux.sh` 调用 `apps/desktop/scripts/package-linux.sh`，x64/arm64 AppImage、tar.zst、deb、rpm | 解压后从任意工作目录运行 `bin/opencode`，同树包含 `share/opencode/opencode-cli` 和版本文件。独立验证 AppImage 无 FUSE 入口。 |

- 从本次源码读取 Bun、Node 和 Rust 工具链。以 dev 的锁为起点用 Bun 重算，保留 Core 的 `sm-crypto`、`jsbn`，做冻结安装。Cargo 命令仅在 `packages/desktop` 运行。打包副本用 `apps/desktop/scripts/set-crate-version.sh` 注入发布版本，不提交临时 Cargo 版本变更。
- 完整 CLI 先构建同版 Rune Web，本地 `--skip-web-ui` 产物须标明不含 Web。每个目标独立输出，核对实际嵌入的 OpenTUI、PTY、FFF、Iroh、watcher 和 ripgrep。打包用 `OPENCODE_RUNE_CLI_BIN` 显式注入，比较独立包、随包 CLI、启动后暂存副本的 SHA-256。缺少 sidecar 时不回退到 PATH 或另一个发行版。
- Windows 两种 ZIP 均以程序旁的 `data/` 为固定引导目录。旧包仅有该目录也兼容，有 `opencode-portable` 却丢失目录时拒绝启动。安装版在 `%LOCALAPPDATA%/OpenCode-Sapphire` 引导，迁移前沿用原位置。全新桌面 ZIP 在暂存后台前选择存放位置，已有配置不弹首启选择。独立 ZIP 可在首次使用前运行 `storage init`，用 `storage link` 关联桌面固定引导目录及其 `profile.id`，用 `storage unlink` 恢复原独立配置。保留 `OPENCODE_PORTABLE_HOME` 临时指定方式。共用时务必指向引导目录，不能直接指向新数据树。
- Windows「设置 → 偏好设置 → 数据存放位置」显示、打开当前路径。选择本地父目录后在其中新建 `OpenCodeData`。登录前无法进入设置时，已有桌面配置可用 `opencode-desktop.exe --move-data` 选择目录并确认。完成退出、停服、实例锁及数据库占用检查后，先复制到目标盘临时目录，校验源文件清单、目标摘要和副本 SQLite/WAL，最后替换引导目录的 `location.json`。保留原数据。现有目标、重解析点、已有外部库或配置冲突、磁盘缺失、标识不匹配均应阻止相应操作。
- 迁移检查目标固定盘、用户可用空间与权限，私有副本逐文件核对摘要，双库按 WAL、完整性、外键和附件引用校验。保留所有原始文件，已有 Git 工作树在原址。中断后桌面在独占锁内检查 `migration.pending` 和指针，CLI 等待桌面恢复。切换后已知的数据库缺失应拒绝启动。历史路径表只在受管本机范围内生效，项目源码、远端路径与会话原文不变。
- Windows 便携服务按注册文件持有独占锁，用自动分配的回环端口，保留显式端口设置。桌面只向注册文件与当前连接一致的本机后台提交公司密码。数据盘迁移沿用同一引导目录的系统凭据，凭据内容不得进入迁移清单或日志。按 `smoke.py` 核对首次取消、默认端口冲突、并发后台、迁移后登录状态和损坏 WAL。
- 数据根内 `desktop` 存放 Rune 数据，`share/config/cache/state` 下的 `opencode` 存放 CLI 数据、配置、缓存和注册，`tmp` 用于临时文件。不得搬运整个用户目录或系统凭据。第三方工具、Windows、共享浏览器和用户项目仍可自行选址。升级前按 [便携说明](pack/windows.txt) 停止旧服务，备份引导目录和活动数据树，保留 Windows Git 长路径及 CLI 指纹隔离。
- Linux 桌面构建的 glibc 上限为 2.31。2.6.3 的 x64 GNU CLI 内嵌 Iroh 需要 2.34，FFF 需要 2.30，PTY 需要 2.29。Iroh 在远程机器功能中按需加载。不得据主程序的 ELF 版本断定所有功能兼容 2.31。需在最低目标发行版验证基本功能、可选模块失败时的行为及较新系统上的远程功能。

## 验证入口与完成标准

根目录执行 `bun run check`。按根规则先读对应测试技能，再从包目录运行测试。桌面遵循其自身 AGENTS.md。

| 工作目录 | 聚焦命令 |
| --- | --- |
| `packages/core` | `bun run script/test.ts test/travelsky test/session-runner.test.ts test/session-model-request-hooks.test.ts test/session-runner-message.test.ts test/git.test.ts test/model-resolver.test.ts test/model.test.ts` |
| `packages/tui` | `bun test test/component/dialog-model.test.tsx` |
| `packages/cli` | `bun test test/portable.test.ts test/travelsky.test.ts test/auth.test.ts test/mini.test.ts test/run/archived.test.ts test/run/process.test.ts test/updater-install.test.ts` |
| `packages/server` | `bun test test/travelsky.test.ts` |
| `packages/protocol` | `bun test test/experimental-identifiers.test.ts` |
| `packages/desktop` | `cargo metadata --locked --format-version 1`、`cargo check --locked -p opencode-desktop`，再使用实际操作系统的打包入口。 |

公司工具 QoderCLI 本次复核使用脱敏场景，未读仓库。采纳的建议包括检查本地认证和公司授权分离、随包原生模块及运行库、sidecar 和缓存版本、免安装相对路径、最低系统基线和发布边界。通用 WebView 假设不适用于当前 Rune 桌面。评审意见不作为实机通过证据。

从最终归档新解压后执行 `travelsky/pack/verify.py`，构建机增加 `--embedded`。在独立配置下执行 `smoke.py` 检查进程、匿名拒绝、已认证的服务和公司状态、暂存副本。另在没有开发工具和预装 VC 运行库的 Windows 普通账号及目标 Linux 系统，验收启动、目录迁移、真实原生模块加载、登录、退出、失效、连接恢复、系统凭据库和窗口布局。分别记录合成服务、真实公司系统、归档检查及原生启动结果。

## 2026-12-18 数据位置与模型授权复核

- 在本地合并提交 `b6431cd371` 上继续修改。根检查完成 35 项，聚焦测试 Core 458、Server 1、TUI 12、CLI 83 通过，6 项 Windows 专属测试在 Mac 跳过。CLI 运行测试使用包内临时 HOME 和 TMPDIR，子进程从该目录解析 Bun 预加载依赖。
- macOS 原生 CLI 通过回环模拟接口登录，按输入顺序列出同模型的三个授权，逐个执行后核对各自端点、凭据、原始模型和 2.6.3 统计，拒绝歧义历史及注销后请求。独立的 QoderCLI 复核采用空目录和合成示例，采纳启动锁、WAL 校验、按行授权和禁止跨行重试等建议。
- 在 Mac 调用实际 Rust 迁移库，以隔离目录和可注入失败的本机改名操作核实双库 WAL、设置、附件、长路径、损坏、断盘、切换失败与再次迁移。Windows 打包脚本补充已解压应用的启动拒绝、迁移助手及重启演练，未执行 Windows 原生流程。四份新版 x64 交叉构建归档回解校验通过。无 Windows 或 Linux 实机、D/E 跨盘及真实企业验收结论。

## 2026-12-18 本地验证

- 合并前双方各有 147 和 7966 个独有提交，处理 39 个冲突路径。沿用 Rune，移植企业行为并重新生成客户端。相对 dev 的锁文件只增加 `sm-crypto@0.4.0` 和 `jsbn@1.1.0`。Bun 1.4.4 离线冻结安装、协议生成一致性、客户端生成和根检查 35 项通过。聚焦测试 Core 453、Server 1、Protocol 1、CLI 85 项通过，CLI 跳过 5 项平台测试。
- 在 macOS arm64 用真实 CLI、独立用户目录和合成服务跑通登录、默认模型执行、一次生成上报、注销及注销后拦截，核实 `toolVersion=2.6.3`、`ideVersion` 为空。另验证后台服务启停、本地匿名 401 和凭据访问 200。Rust 桌面通过 macOS 和 Windows MSVC 目标的编译检查。未登录真实企业系统。
- 在 Mac 交叉构建 x64 桌面和 x64-baseline CLI。Windows 桌面使用 Rust gnullvm 和 Zig，Linux 使用 GNU 目标，桌面均为 `release-quick`。本地 CLI 未内嵌 Web UI。四个归档回解后核对版本文件、可执行格式、运行库、锁定原生模块和 sidecar 哈希。移除 VC 运行库、错用架构或 libc、遗漏或混入旧 OpenTUI 的反例均被拒绝。
- Windows 验证了主 DLL 版本和入口、便携标记及运行库，Linux 验证了相对路径、可执行位及各模块符号版本。尚无 Windows 或 Linux 实机启动结果。原生工具链流水线、安装包、其他架构、系统凭据库、同盘迁移及真实业务验收仍待验证。未推送、触发 Actions 或发版。

## 2026-11-12 合并验证

- 合并保留 `runStep` 新增的 `interruption` 参数及企业统计调用；企业统计从上游已移除的 `App.Metadata` 迁移到 `App.Service`。实际统计版本及测试对齐 2.2.7，`ideVersion` 仍为空。
- 以 dev 锁文件为起点，用 Bun 1.4.4 重算，仅增加企业需要的 `sm-crypto` / `jsbn`；`bun install --frozen-lockfile` 完整安装及 postinstall 通过；上游遗留的未应用 patch 警告仍存在。
- 相对 `dev` 的本次增量 `git diff --check dev` 通过；整个合并相对旧 Sapphire 的检查仍报告 dev 自带测试空白及依赖 patch 上下文缩进，未重写上游内容。
- 从 `packages/client` 运行 `bun run generate` 重建合并后的客户端；根目录 `bun run check` 通过。Core 企业/会话 309 项、CLI 3 项、Server 1 项、App 状态机 39 项、Desktop 配置/凭据 12 项通过。
- 用安装的 app-builder-lib 模板和 NSIS 编译器，在 macOS 上编译 x64/arm64 的安装/卸载四种组合通过；载荷使用测试文件，仅证明脚本可编译。4 项 Windows 行为测试本机跳过，已加入 Windows 打包工作流；实际 Windows/Linux 产物、云桌面、原生密钥环、公司服务及 UI 未重新验收。
- 用户报告的首次安装“无法抽取 Uninstall OpenCode”尚无完整错误路径及现场复现，不能确认是文件占用、权限、临时盘空间或其他原因；此次没有绕过卸载文件写入失败。可先使用解压版部署，再在 Windows 收集完整报错定位。

## 2026-11-13 Windows 便携版启动修复

- 用户截图明确显示 `ENOSPC`：从 D 盘 `resources/opencode-cli.exe` 复制到 C 盘 `%APPDATA%/ai.opencode.desktop/cli/2.2.7-x64/*.tmp` 失败。这是启动时 CLI 暂存的空间错误，不能据此推断此前 NSIS 卸载文件抽取错误也是同一根因。
- 用户确认采用同盘便携数据方案。保留 CLI 版本/架构隔离、后台服务生命周期与清理规则，只在 Windows packaged exe 旁存在 `data/` 时切换目录；版本及企业统计仍为 2.2.7。
- 本地 `bun run check` 通过；Desktop 路径/服务相关 38 项、Updater 45 项通过。新增 `script/windows-portable.test.ts`，在 Windows x64 工作流启动真正的打包 exe，并检查便携 CLI 副本及本地服务健康；macOS 跳过这项，实际 CI 结果以对应运行记录为准。

## 已替换的旧约束

- 不再要求 `packages/opencode`、`packages/desktop-electron`、旧 SDK 生成脚本或 `publish.yml`；按当前包结构和原生构建入口处理。
- 不再固定 `ServerProvider > AuthProvider > GlobalProvider`；要求实际服务上下文有效、全 Shell 登录门禁正确，并跟随当前原生路由实现。
- 旧模型选择 `.find(...)` 修复和无生产调用者的 `ProtocolTraceStore` 不直接搬回；使用当前模型选择和原生诊断能力。
- 旧 `baseline-checklists` 及设计稿可从 Git 历史查阅，不恢复为强制保护规则。本文件集中维护现行要求，避免多份清单冲突。
