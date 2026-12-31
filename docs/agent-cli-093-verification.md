# OOOSplat 0.9.3 开发版 · Agent 与 CLI 回归验收

2026-12-31 · Windows x64

**175/175 通过**：原黑盒去重后的 169 项全部覆盖，新增 6 项。两组最终原生测试同一构建，均无失败、跳过、重试或报告错误；不含下表之外的定向补跑。

| 测试 | 通过 | 本地 runId |
| --- | ---: | --- |
| 仓库原生回归 | 136/136 | `20261231021420966-47082292-bd5d-4258-8a19-fa191d967bb0` |
| 独立黑盒脚本 | 39/39 | `20261231020626287-33e489ee-3dcd-4447-b0d8-fb26cacad2f1` |

另行验证：前端 119 个文件、1,578 项测试通过；Rust 库测试 1,878 项通过、0 失败、90 项按配置忽略。应用和 E2E 的 TypeScript 检查、Vite 生产前端构建通过。以上不计入 175 个端到端用例。

本次针对 `feat/optional-engine-components` 工作树中的 0.9.3 开发内容；测试时应用清单仍为 `0.9.2`，未修改版本号或发版。验收重点是项目内的 Agent 工作流与桌面协作，不能把它视为正式安装包或真实模型质量验收。

- Windows 原生 Tauri / WebView2、同包 `ooosplat` 和 `splatstudio` CLI、回环 MCP。单 worker，自动重试 0。开启历史索引恢复和原生视口测试。
- 项目目录与第三方配置隔离，GPU、外部引擎和分割结果为测试替身。审核用例逐张查看了两层遮罩、修正裁剪、相邻帧及两轮三视角对照图。只核验流程和文件归属，不评价真实重建效果。
- 定位模型检查了交给系统的目标路径；没有操作真实文件管理器。未连接真实第三方账户，未下载组件，也未对用户项目做重训。真实客户端另按 [接入与审核验收](agent-acceptance.md) 执行。

## 按确认方案核验

| 编号 | 结果与验证重点 | 主要用例 |
| --- | --- | --- |
| 01 训练与发布 | 暂停还未解除时保留等待；跨轮发布成功后，实际训练节点恢复「当前模型」「预览模型」「定位模型」。四条路径在冷启动前后共 8 次检查，另测重建和训练连续暂停。 | desktop-stages、08-locate、11-checkpoints |
| 02 会话保护 | 新旧 CLI 都不把会话值放进参数解析错误。用合成值检查标准输出、错误输出及 JSON，包含重复参数、等号写法及无关参数出错。正常连接仍能向获授权的调用方返回会话。 | desktop-boundaries、离线异常矩阵 |
| 03 命令边界 | 逐个比对命令帮助、Schema 和全局选项。给 project create、task cancel 等不支持去重的操作传提交选项会被拒绝，不创建项目、不取消现有任务。 | 01-boundaries、desktop-handover、离线命令检查 |
| 04 状态与候选 | 保留旧字段，新增 executionState、waitingReason 等。区分等待继续、等待审核、意外中断和已交付。训练候选可以有效且可采用，但不能当作下一步重建输入。 | agent-review、desktop-stages、12-usability |
| 05 少图确认 | 12 张照片的查看、预检、正式提交均说明数量、风险和继续条件。未确认不启动计算。单目录且条件合适才建议 VGGT-μ，不自动安装或切换。 | desktop-boundaries、07-discovery、MCP 输入单测 |
| 06 候选损坏 | 缺失前景遮罩时显示具体原因，区分原始重建与改动版，标记不可用；可查原始文件名，不替用户采用。 | desktop-correction、04-correction |
| 07 恢复导航 | 13 组观察覆盖即时、延迟、键盘、小窗口、不同按压方式及相同统计值。目标展开并保持焦点，无误采纳，显式切回后均成功生成。 | 04-correction、09-timing、10-pointer |
| 08 项目错误 | 区分无效编号、未登记、目录离线、访问受限及元数据损坏。原生测试使用隔离测试目录模拟离线与文件缺失，不拔真实磁盘。 | desktop-boundaries、desktop-index-recovery、目录单测 |
| 09 已完成阶段 | 非法修改提示已完成阶段、冲突参数、可调整项与恢复方式。预检不改账，正式拒绝不消耗停点、不重算相机。 | desktop-stages、11-checkpoints |
| 10 普通项目重训 | project retrain 复用已核验训练集，CLI 仅产出候选。核对预检、精确参数、分叉、取消、请求重放、同长度换图、明确采用、保留原件和重启。 | desktop-stages、desktop-steps、engine-retraining、03-versions |
| 11 参数说明 | 按命令检查可见参数和说明。协议与用法参见 [CLI 手册](desktop-cli.md)，详细限制以对应命令的 `--schema` 为准。 | CLI 发现单测、离线命令检查 |
| 12 中英文 | 保持灰色图标开关，统一接管、接入和 MCP 设置的名称。常见 CLI 错误可用 `--lang zh-CN` 或 `--lang en` 切换，错误码不依赖语言。 | agent-accessibility、07-discovery、desktop-boundaries |

## 证据口径

原黑盒的 12 轮记录含有同名复查。按文件名、分组和用例标题去重，原始清单为 169 项。复跑保留原用例身份，更新已经改变的预期，同时独立检查旧写法是否被拒绝。这不是把旧断言原样重复执行。

- 新增 6 个仓库用例：错误输出与重复创建、项目存储分类、少图授权、普通项目重训采用、取消后重放、训练期间同长度替换原图。旧用例内增加了停点前后、精确参数、候选导航、权限交接等断言。
- 独立黑盒使用原验收脚本的隔离副本，按新术语、参数与交互更新预期。记录中 1,022 次 CLI 调用，另有 3 个会话/观察用例附带 37 次，合计 1,059 次；其中包含预期拒绝。430 条显式检查没有失败。未把仓库测试的命令、离线矩阵、定向补跑重复计入。
- 离线检查沿用原检查脚本，仅修改二进制目录。151 次命令发现检查、168 次参数边界调用及 16 次纯文本调用合计 335 次。原 44 次异常会话值回显（32 次 JSON 路径和 12 次纯文本）在这次复核中均未复现。原有的 42 个可执行路径的长选项不一致、26 个路径共 79 处非全局参数说明缺失也已消除。本次共检查 50 个节点，含根、分组和新增的项目重训命令。
- 测试只使用合成会话标记。没有在本文归档真实凭据、原始命令输出或用户素材。

## 复测中保留的异常

- 首次仓库回归（`20261231014358116-2ce1c42b-cdb0-4413-8401-c8a93c53161e`）为 130/135。1 项把正式失败回执多出的操作编号误当成确认信息不一致；3 项给同步取消或采用附加了仅计算请求支持的参数；1 项沿用“发布后历史步骤仍应等待”的旧预期。现分别核对确认字段和操作编号、非法参数无副作用和合法命令的授权、各暂停时点及最终模型归属。
- 新增同长度换图用例首次未找到要释放的测试任务。测试改为确认实际引擎调用所属的任务和轮次，再释放相同的等待点。定向复查（`20261231020613997-82d41e66-55b4-4d8a-91a3-c00f7182ec1d`）验证 `INPUT_CHANGED`、没有新增候选、旧成品摘要不变，恢复图像后可再次预检。
- 独立复跑首轮（`20261231012315181-59f033c1-187e-4a93-8c68-b5b3819a5453`）为 37/39。两项还在查找旧的英文名称，已改为校验 `Manual control` 和 `Agent control`。这些轮次的结果均未计入最后一轮通过数。
- 13 次恢复观察未重现历史上的间歇性折叠，不能据此断言所有设备或任意竞态下都不会发生。

## 复核方式

在仓库根目录，使用已配置的 Windows 原生测试环境。不要把正式客户目录当作测试数据。仓库回归命令：

```powershell
$env:OOOSPLAT_E2E_RECOVERY='1'
$env:OOOSPLAT_E2E_REQUIRE_PREVIEW='1'
node scripts/playwright-e2e.mjs run --workers=1 --retries=0 agent-accessibility.spec.ts agent-integrations.spec.ts agent-review-mcp.spec.ts agent-review.spec.ts desktop-boundaries.spec.ts desktop-competition.spec.ts desktop-control.spec.ts desktop-correction.spec.ts desktop-exit.spec.ts desktop-handover.spec.ts desktop-layout.spec.ts desktop-stages.spec.ts desktop-steps.spec.ts engine-parameter-order.spec.ts desktop-index-recovery.spec.ts engine-retraining.spec.ts
```

独立黑盒和离线 CLI 检查为本机专项复测，脚本及附件不随软件分发。上面的命令仅复现仓库内的 136 项。每次原生运行都有独立目录 `.cache/e2e/artifacts/<runId>/`，可用 `report.json` 查看结果，并核对 `build-before.json`、`build-after.json` 中的桌面程序、两份 CLI、锁文件和资源清单。报告编号为本地证据索引，不代表发布版本号。

两份最终 `report.json` 的 SHA-256：

- 仓库：`6d9910c001d612cc68575f0ca7bf46827d870a8663ed6f7e3898a1bf04bce0dd`
- 黑盒：`8c4f22ead98f30609418127a56f44431b4e2b7a4bd79e6660cda5d017808194a`
