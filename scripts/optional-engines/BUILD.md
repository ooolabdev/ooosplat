# Windows x64 可选引擎离线打包

`pack.py` 在构建机上读取已经编译好的隔离环境，默认生成带 `Local build only` 标记的本地测试包。`distribute.py` 只读核验组件包，也可以另建一个供发布者手动上传的目录。两者只用 Python 标准库，不执行输入程序、不安装软件、不联网、不改写宿主或仓库索引。用户在桌面端导入离线包，无需运行脚本、pip、CUDA SDK 或编译器。

## 构建输入

按[构建机说明](bootstrap/README.md)和[输入锁](bootstrap/inputs.lock.json)准备固定提交、补丁、嵌入式 CPython 3.12.7 x64、torch 2.8.0+cu128 和依赖。选型依据见[第 01 阶段验证记录](../../tests/engine-validation/README.md)。准备独立的本地目录，构建期间保持只读。使用普通文件，符号链接、硬链接、目录联接和其他重解析点会导致构建失败。

```text
stage/
  runtime/   python.exe、python3.dll、python312.dll、python312.zip、标准扩展、LICENSE.txt、libjpeg.dll、deflate.dll
    licenses/jpeg-<包版本>/README
    licenses/libdeflate-<包版本>/COPYING
  py/        torch、simplejpeg、pycolmap、numpy、typing-extensions、sympy、scipy、opencv-python-headless
  extra/     pillow、mpmath、filelock、networkx、jinja2、MarkupSafe、fsspec、tqdm
  fs/        FlashSfM 源码副本，含 flashsfm/flashsfm.dll
  igs/       InstantGS 源码副本，含 train.py、lpipsPyTorch/__init__.py 和三枚已原位构建的 .pyd
  mu/        VGGT-μ 源码副本，含 src/vggtmu/
  vggtmu.pt  固定权重，仅归入 vggt-mu
```

三个源码副本均保留根目录 LICENSE 或 COPYING 及上游 NOTICE。JPEG 的 README 和 libdeflate 的 COPYING 必须包含有效文本，随包放在上面的版本子目录中。保留每个 Python 发行包的 `.dist-info/METADATA`、许可证、配套的 `.libs` 和加载顺序文件。

打包前会检查 16 个发行包的名称、版本及其 `.dist-info/` 中是否有非空 LICENSE、LICENCE 或 COPYING 文件。脚本还检查纳入的 PE 文件是否为 AMD64、带 CPython 标签的扩展是否匹配 cp312，以及三个 CPython 核心文件是否含 3.12.7 嵌入版的固定版本标记（3.12.7150.1013）。这些检查不验证签名或法律条款。

对指定目录和文件类型采用白名单，不收录 pip、构建目录、头文件、静态库、缓存、额外 exe、原始 `._pth` 或含本机来源的 `direct_url.json`。保留官方嵌入包的标准库 ZIP 原件。

InstantGS 三枚扩展位于 `igs/` 根目录，模块名分别为 `_instantgs`、`instantgs_cuda_context` 和 `instantgs_image_loader`，后缀均为 `.cp312-win_amd64.pyd`。保留 `arguments/`、`scene/`、`utils/` 的训练代码和 `instantgs/__init__.py`。训练器会导入 `lpipsPyTorch`，即使使用 `--skip_lpips` 也要带上其初始化模块。沿用该参数，避免请求未打包的 LPIPS 权重。

VGGT-μ 权重必须是 483636107 字节，SHA-256 必须为 `aa0c5fdbb8120c07e725ad167927265d7b929b2f69810d1ee22c59763094b709`。没有跳过校验的命令行选项。构建前还要独立核对 Python 签名和补丁版本、torch 轮包摘要、源码提交与本地补丁、原生库来源和 GPU 架构。目录名、PE 头与包元数据无法证明这些内容。

`.2` 版 FlashSfM 要求原生扩展内含 7.5、8.0、8.6、8.9、9.0、10.0 和 12.0 架构的 CUDA 代码，InstantGS 不含 7.5。构建和打包时检查实际二进制，不能只改配置。`gpu-runtime` 与 `vggt-mu` 可按原摘要复用。新包须与内置对应 `config/optional-engines.json` 的应用一起发放；`config/optional-engines-legacy.json` 仅用于识别已安装的受信旧版，不能作为新包的导入来源。

## 调用

在仓库根目录运行，推荐使用 Python 3.12。输出目录必须尚不存在，其父目录须已存在。默认适配器是脚本旁的 `adapter/`，必须含 `run.py` 与 `ooo_ply.py`，三件引擎包各保留一份。

```powershell
$pack = 'scripts/optional-engines/pack.py'
python -B -S $pack --source E:/build/stage --out E:/build/ooc-local
python -B -S $pack --source E:/build/stage --out E:/build/ooc-flash --only flashsfm
```

只构建所选组件时无需准备其他组件。可重复 `--only`。参数 `--runtime`、`--py`、`--extra`、`--flashsfm`、`--instantgs`、`--vggt-mu`、`--weights`、`--adapter` 分别覆盖默认输入路径。重复 `--py` 或 `--extra` 可以合并分散的包目录，显式传入后须列全该组输入。重复模块、重复发行包和目标路径冲突均报错。`--dll-dir` 可重复，用于补齐解释器目录中尚未包含的私有 JPEG、deflate 和 VC 运行库。

```powershell
python -B -S $pack --source E:/build/stage --out E:/build/ooc-runtime --only gpu-runtime `
  --py E:/build/stage/py --py E:/build/more-py --dll-dir E:/build/private-dlls `
  --notices E:/build/notices
```

`--notices DIR` 读取 `DIR/<id>/` 下已整理的许可和通知文本，保留相对层级放入组件的 `licenses/`。每件还包含 `NOTICE.txt`，列出目标版本、来源或依赖及收集到的通知文件。应补齐所有运行库、图像编解码库、传递依赖和权重的许可材料。尤其要单独审查 DINOv3 编码器权重条款。**版本、许可、通知和分发权利未确认前不得发布。**

## 产物和复核

| id | version | 主要内容 |
| --- | --- | --- |
| gpu-runtime | 2.8.0-cu128.1 | 共享的 runtime/、py/、extra/ |
| flashsfm | 0.1.0-cba6ac9.2 | adapter/、upstream/flashsfm/ |
| instantgs | 0.1.0-ead9118.2 | adapter/、upstream/train.py 及训练扩展 |
| vggt-mu | 1.0.0-2d751cf | adapter/、upstream/src/、weights/vggtmu.pt |

- `<id>.ooc` 是单个 gzip 流。解压后依次为 ASCII `OOC1`、小端 u32 文件表字节长度、紧凑 UTF-8 JSON 文件表、与表顺序一致的文件内容。对象按 `id, version, files` 写入，文件项按 `path, size, sha256` 写入。相对路径使用正斜线，按 UTF-8 字节排序。拒绝 Windows 设备名、非法字符、目录穿越、大小写及文件与目录冲突。
- `<id>.files.json` 是表的逐字节副本，不附加换行。它便于在构建机审查文件列表，无需解压整个运行时。
- `index.json` 和标准输出均为数组。每项包含 `id`、`version`、压缩文件字节数 `bytes`、净文件大小之和 `installedBytes`、整个 gzip 文件的 `sha256`、原始 JSON 表的 `indexSha256`、运行内容的 `payloadSha256` 和 `url`。摘要均为小写十六进制。进度写入标准错误。
- `payloadSha256` 用于复用同版本的现有安装和标识实际运行内容。对紧凑 UTF-8 JSON `[id,version,files]` 计算摘要，文件顺序和字段沿用 OOC1，仅排除根目录 `NOTICE.txt`、gpu-runtime 的 `licenses/CUDA-LICENSE.txt` 和 vggt-mu 的 `licenses/DINOv3-LICENSE.md`。重打包只改这些声明时不要求用户重新安装。旧索引未提供此字段时仍要求完整匹配。开始运行和迁移前仍按原安装表逐文件校验。新导入和分发始终校验完整包及其文件表，`catalogId` 仍绑定实际分发包。
- 默认 `url` 为空。本地构建可用 `--url flashsfm=https://example.invalid/flashsfm.ooc` 测试 HTTPS 元数据。0.9.3 网盘分发要求六个包的 `url` 均为空，分享链接由内置配置或更新清单单独提供。不要信任下载地址旁另附的索引。

构建过程分块读取文件，先测量、再压缩并复核每个文件的摘要。仅在全部成功后才把临时目录改名为输出目录。为复现压缩字节，应固定构建机 Python 和 zlib 版本，保持输入文件内容及路径大小写一致。gzip 不嵌入文件名，时间戳固定为 0，压缩级别为 6。

## 将受信索引绑定到主程序

默认使用仓库的 `config/optional-engines.json`。如果重建了原生扩展，不能假定即使版本号相同，输出也会逐字节一致。先复核新生成的文件表、版本和分发范围，再在**构建进程**设置 `OOOSPLAT_COMPONENT_INDEX` 为可信 `index.json` 的绝对路径。运行中的客户端不读取这个环境变量，也不接受外置索引。只打某一个引擎时，最终索引仍须包含对应的 `gpu-runtime` 记录。

## 准备 0.9.3 离线分发

**只在本地打包，独立上传。** GitHub Actions 不生成、不托管也不上传 `.ooc`。构建客户端使用仓库里的校验清单 `config/optional-engines.json`、`config/optional-models.json` 和公开地址配置 `config/component-downloads.json`。不要把构建输入、组件包或网盘账号凭据放进仓库。

### 1. 准备通知

正式离线包不需要审批文件，也不必先打一套本地包。发布者仍须确认实际文件、修改及使用方式符合上游许可。以下检查只验证文件和字节，不授予分发权。

- 保留构建输入的许可、版权及修改声明，尤其是 FlashSfM 的 `fs/NOTICE`。打包工具会收集 CPython、编解码库、16 个 Python 发行包及引擎的许可。
- 将 [Meta DINOv3 官方许可正文](https://raw.githubusercontent.com/facebookresearch/dinov3/main/LICENSE.md) 完整保存在 `--notices DIR` 的 `vggt-mu/DINOv3-LICENSE.md`。固定版本为 2025-08-19，原始 UTF-8、LF、7,503 字节，SHA-256 为 `25d122eb8f5b880fd23c736fb6ea8018ee45c12237e00b8a86d14c653904999e`。如上游正文有变化，请先核对版本，不要自行改写。
- 共享运行库自动收录构建输入中的 `cuda/LICENSE`（[CUDA 12.8.1](https://docs.nvidia.com/cuda/archive/12.8.1/eula/index.html)，63,021 字节，SHA-256 为 `e2c71babfd18a8e69542dd7e9ca018f9caa438094001a58e6bc4d8c999bf0d07`）。也可把同一原文放在 `DIR/gpu-runtime/CUDA-LICENSE.txt`；显式提供的文本有误时不会回退。按实际运行库补齐 [cuDNN](https://docs.nvidia.com/cudnn/reference/eula/) 等其他适用的通知。核对与应用配套使用的范围后再公开分享。

### 2. 分别准备四个引擎相关包和两个模型包

```powershell
$pack = 'scripts/optional-engines/pack.py'
python -B -S $pack --source E:/build/stage --notices E:/build/notices --distribution --out E:/build/distribution
```

只有显式使用 `--distribution` 才会生成可供导出工具核验的包。此模式拒绝 `--only`、`--url`、缺少必备许可、CUDA 或 DINOv3 正文摘要不符。先检查全套文件，确定每件包除根部 `NOTICE.txt` 之外的 OOC1 文件表摘要，将其写入相应通知；压缩时再逐项核对，输入有变化则整批失败。普通本地构建仍带测试标记，不用于发布。

脚本内的 `DISTRIBUTION_LAYOUT` 用来拦截遗漏的必需文件或意外带入的模块。它只检查相对路径：排除根部 `NOTICE.txt` 和补充文本目录 `licenses/` 后，用升序路径逐行拼接（UTF-8，每行包括最后一行结尾为 LF）计算 SHA-256。常规重新打包不需要更新它。升级依赖时，如果提示文件集合有变化，先对照本地包的 `*.files.json` 查清差异，再更新对应组件的范围；实际文件内容仍由客户端内置索引核对。

复核输出的 `*.files.json`：对比上一版的路径、大小和摘要，确认新增或修改的文件符合预期。将核对后的 `distribution/index.json` 作为仓库的 `config/optional-engines.json`，再构建对应客户端并验证安装。不要在用户的安装目录手动替换清单。导出工具只信任仓库中的内置索引，不读取 `OOOSPLAT_COMPONENT_INDEX` 或包旁的索引作为信任依据。若构建进程使用了覆盖路径，务必确认内容一致。

对于 AI 模型，按 `engines/mask-models.json` 中的版本和路径取得原始文件，用原文件名放在同一目录中（去掉 `onnx/` 等子目录）。本机已有完整四包时只需要执行以下一步：

```powershell
python -B -S -X utf8 scripts/optional-engines/pack_models.py --source E:/build/model-files --out E:/build/models
```

脚本不联网，核对固定版本的每个原始文件，打出 `sam.ooc`、`dino.ooc` 和文件表，包内附通知与许可。复核 `models/index.json` 与仓库的 `config/optional-models.json`。文件摘要或压缩包字节改变时需复核并同步内置清单后再构建客户端。模型锁和引擎索引互相独立。

### 3. 只读核验，导出七个文件

```powershell
$dist = 'scripts/optional-engines/distribute.py'
python -B -S $dist --source E:/build/distribution --models E:/build/models --check
python -B -S $dist --source E:/build/distribution --models E:/build/models --out E:/build/OOOSplat-0.9.3-offline
python -B -S $dist --source E:/build/OOOSplat-0.9.3-offline --check-export
```

省略 `--out` 时只读，成功返回 `catalogId` 和包文件名。六个包已在同一目录时省略 `--models`。检查涵盖六个固定组件、版本、压缩大小和摘要、单个 gzip 流、OOC1 文件表摘要、安装大小、路径及所有成员摘要。脚本从包内读取 `NOTICE.txt`，复算不含该通知的文件表摘要并检查许可材料。缺失、改写或仍标有 `Local build only` 的通知都会阻止导出和清单输出。失败时返回非零退出码，请按错误提示复核。

输出必须是源目录之外的全新本地目录，父目录已存在。禁止链接、联接、重解析点和覆盖。全部核验成功后才分块复制，复制期间再核对压缩包大小与摘要，并回读目标文件校验，最后将临时目录改名。源文件不变。`--check` 可检查只有组件包的原始目录，`--check-export` 还要求恰好七个文件且 `安装说明.txt` 内容完全匹配。

发布者自行将以下七个文件放到同一个网盘目录。不要附带构建索引、脚本或额外压缩包。

```text
dino.ooc
flashsfm.ooc
gpu-runtime.ooc
instantgs.ooc
sam.ooc
vggt-mu.ooc
安装说明.txt
```

中英文说明会提示用户将所需原文件下载到同一文件夹，无需解压。仅扩展引擎首次安装需要 `gpu-runtime.ooc`。在「设置 → 组件管理 → 智能抠图 / 目标识别 / 相机重建 / 模型训练 → 批量导入」选择文件夹。单个 AI 模型仍支持「+ 添加 → 下载」和「+ 添加 → 导入离线包」。

### 4. 配置客户端和更新清单中的链接

获得可公开分享的地址后，使用上一步的本地目录再次核验。`$publicShareUrl` 和可选的 `$publicShareCode` 仅代表发布者拟公开的网盘分享信息。脚本不登录、不访问网盘、不上传、不写入更新清单。请勿提供网盘密码、Cookie 或令牌。

```powershell
python -B -S $dist --source E:/build/OOOSplat-0.9.3-offline --check-export --quark $publicShareUrl
python -B -S $dist --source E:/build/OOOSplat-0.9.3-offline --check-export --quark $publicShareUrl --quark-code $publicShareCode
```

确认分享页只列出本次导出的七个文件。将核验命令输出的 JSON 片段放入 `config/component-downloads.json`，在构建应用时一并内置，无需把组件包放入安装程序。应用只使用与平台及六个包的 `catalogId` 都匹配的条目。即使更新服务暂不可用，仍可通过组件管理中的按钮打开系统浏览器。

已有客户端需要更换分享时，可将同一片段合并到线上更新清单，保留其他平台、其他目录和应用安装包的字段。匹配的线上条目优先。要停用内置链接，将该平台下对应 `catalogId` 的值明确设为 `null` 并保留该键；删除键会回到内置地址。更新清单和客户端均不接受网盘作为软件包校验清单来源。

仅接受 `https://pan.quark.cn/s/<ID>`，ID 为 1 到 128 位 ASCII 字母或数字，不接受额外路径、查询参数、端口或片段。公开提取码为 1 到 16 位 ASCII 字母或数字，省略时输出 JSON `null`。核验成功后，标准输出仅含以下结构的 JSON 片段。

```json
{"componentDownloads":{"windows-x86_64":{"<catalogId>":{"quark":"https://pan.quark.cn/s/<ID>","quarkCode":null}}}}
```

`catalogId` 按组件 `id` 的 ASCII 升序排列六项，依次为 `dino`、`flashsfm`、`gpu-runtime`、`instantgs`、`sam`、`vggt-mu`。每项写为 `id:小写sha256`，使用整个 `.ooc` 的摘要，每行末尾都有一个 LF，包括最后一行。对拼接后的 UTF-8 字节计算 SHA-256，输出小写十六进制。分享地址和提取码不参与计算。四包版客户端的旧键如需保留，请不要覆盖它。

## 宿主启动

`runtime/python312._pth` 固定为下列四行，不启用 `import site`，不写入构建机路径。

```text
python312.zip
.
../py
../extra
```

宿主先验证两个组件的身份和摘要，再以独立工作目录及受限环境直接执行下列命令。这里的两个根目录指已验证的安装目录，`$request` 是宿主生成的本次请求 JSON 的绝对路径。不要把外部命令行直接转交给解释器。

```powershell
& "$runtimeRoot/runtime/python.exe" -I -S -B -u -X utf8 "$engineRoot/adapter/run.py" $request
```

入口从自身 `__file__` 确定本件的 `adapter/` 和 `upstream/`，VGGT-μ 使用 `upstream/src/` 和本地权重绝对路径。仅显式加入本次使用的受信目录。无需复制适配器、修改共享 `._pth` 或把工作目录加入模块搜索路径。子进程 PATH 按验证记录限制为 Windows System32 和 Windows，清除 Python、CUDA 和构建环境注入的变量。

## 离线自测

```powershell
python -I -B -S -X dev -W error -m unittest discover -s scripts/optional-engines -p "test_pack.py"
python -I -B -S -X dev -W error -m unittest discover -s scripts/optional-engines -p "test_distribution.py"
```

要连同适配器与构建准备脚本一起自测，可运行以下命令。

```powershell
python -I -B -S -X dev -W error -m unittest discover -s scripts/optional-engines -p "test_*.py"
python -I -B -S scripts/optional-engines/bootstrap/test_bootstrap.py
```

打包和分发测试只在脚本目录下临时构造小型文件，独立解码协议并检查摘要、复现性、筛选、失败清理、路径安全、正式包必备通知和分享格式。测试内局部替换模型和许可的校验常量，使用临时合成索引。真实归档仍须在隔离环境验证导入、驱动、三条 GPU 流程和安装行为。

## 在隔离目录复验导入

使用六包分发目录验证所有压缩包，并单独在临时目录安装 AI 模型。桌面用例将两包复制到独立用例目录，测试批量、重启、移除与单包导入。建议预留 3 GiB 加编译所需空间。只测模型时不设置 `OOOSPLAT_OFFLINE_BATCH_QA`。

```powershell
$env:OOOSPLAT_MASK_PACKAGES_QA = 'E:/build/OOOSplat-0.9.3-offline'
cargo test --locked --offline --manifest-path src-tauri/Cargo.toml --lib -- real_model_archives_install_and_reuse_without_gpu mixed_six_package_import_keeps_models_out_of_engine_storage --ignored --test-threads=1
node scripts/playwright-e2e.mjs run engine-offline.spec.ts --workers=1 --retries=0
```

第一项原生测试只读核验六个真实包并安装两个模型；第二项使用小型运行库测试包和其余五个真实包，验证混合安装与目录隔离。混合安装也需要临时复制输入文件，建议为其预留 4 GiB。

若要完整复验真实运行库和三个引擎，确认四个受信的 `.ooc` 文件和当前客户端内置索引匹配，放在工作树 `.cache` 下的一个本地文件夹中。在工作树根目录使用专用 PowerShell 会话，逐条运行。两条命令均不会登录网盘或请求公开分享。它们测试的是安装，不运行包内 Python、GPU 重建或训练。

```powershell
$env:OOOSPLAT_OFFLINE_BATCH_QA = (Resolve-Path -LiteralPath '.cache/engine-check/release-candidate' -ErrorAction Stop).Path
cargo test --locked --offline --manifest-path src-tauri/Cargo.toml --lib -- --ignored --exact components::hardware::tests::real_offline_batch_and_reuse --test-threads=1
node scripts/playwright-e2e.mjs run engine-offline.spec.ts --workers=1 --retries=0
```

- 库测试使用私有临时目录、模拟的合格显卡，并校验安装后的全部文件。除编译缓存外需预留约 6 GiB。
- Windows WebView2 E2E 用隔离实例的真实组件管理界面和原生安装器，替代的是显卡信息、系统文件夹选择与确认对话框。实包场景将四个文件复制到用例私有目录，按实际文件大小、安装空间和额外 2 GiB 余量预检。会重开应用、在没有运行库文件的第二个目录补装训练器，再验证卸载保护。预留至少 11 GiB 加编译所需空间。未指定变量时只运行不需要实包的负向场景。
- 发版前仍须使用实际发布包、正式客户端和可公开的链接人工确认打开分享、复制提取码、网盘下载和导入全过程。勿使用测试包制作分发目录。

## 在真机复验组件组合

在符合[硬件要求](../../docs/optional-engines.md)的 Windows 机器上，准备仓库内置的 COLMAP、Brush 和一张空闲显卡。以下验证会执行真实重建和训练，不访问正常客户端的组件目录。请从仓库根目录运行，使用未被其他测试占用的专用目录：

- `.cache/engine-check/release-candidate/`：与编译时索引一致的四个 `.ooc` 包。自行构建时，先将 `OOOSPLAT_COMPONENT_INDEX` 指向已核对的新 `index.json` 的绝对路径。
- `.cache/engine-check/baseline/images/`：恰好 32 张同尺寸、同场景且相邻视角有重叠的 8 位 RGB 照片，不含子目录、隐藏文件和其他内容。

```powershell
$env:OOOSPLAT_OPTIONAL_QA = (Resolve-Path -LiteralPath '.cache/engine-check').Path
cargo test --locked --offline --manifest-path src-tauri/Cargo.toml --lib -- --ignored --exact --nocapture components::native::offline_generation
```

请单独执行此用例，测试进程内的组件路径覆盖一直有效。首次导入使用 `component-profile/`，同目录复跑会复用已校验的组件。每次在全新的 `proof-*/` 下保存三份重建回执和六组训练输出，逐项核对 1000 步、非空点数、文件大小、路径和 SHA-256。产物校验通过只说明流程可用，不代表不同引擎的画质相同。
