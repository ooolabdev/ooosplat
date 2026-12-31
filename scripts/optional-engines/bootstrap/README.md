# Windows x64 可选引擎构建输入

用于构建机本地复现[技术验证](../../../tests/engine-validation/README.md)的 CPython、FlashSfM、InstantGS 和 VGGT-μ。输出目录可直接传给[离线打包脚本](../BUILD.md)的 `--source`。这里不构建 viewer，不运行训练或推理，不安装软件或发布文件。

## 构建机

- Windows x64，已有 Python 3.11 以上版本运行引导脚本。验证使用 Python 3.12.7，脚本只依赖标准库。
- 已有 MSVC 14.44 x64、Windows SDK，`--vs-root` 下有 `VC/Auxiliary/Build/vcvars64.bat`。只对子进程激活工具链。默认两项并行编译，可用 `--jobs 1`。
- `--packages` 是已有本地开发包的只读父目录，包含解压的 `python-3.12.7-h14ffc60_0`、`jpeg-9e-h827c3e9_3` 和 `libdeflate-1.17-h2bbff1b_1`。保留原始目录层级，包括 CPython 的 `include/` 和 `libs/python312.lib`、两个编解码库的 `Library/` 和 `info/licenses/`。不需要激活或更改原环境。这些本地包不在网络下载清单中。
- 选择新的私有工作目录。单份构建含缓存约 12.1 GiB，建议预留 15 GiB。路径宜短，以免超过工具链的路径限制。只使用已知可信的工作目录和缓存。

## 构建与复查

在仓库根目录用 PowerShell 执行。示例路径可替换为构建机上的实际位置。

```powershell
$bootstrap = 'scripts/optional-engines/bootstrap/bootstrap.py'
$work = 'E:/build/optional-native'
$packages = 'E:/Software/Anaconda/pkgs'
$msvc = 'E:/BuildTools'
python -I -B -S $bootstrap build --work $work --packages $packages --vs-root $msvc
if ($LASTEXITCODE -ne 0) { throw 'Build failed' }
python -I -B -S $bootstrap verify --work $work
```

`build` 先获取并核对输入，拒绝覆盖已有构建。也可先在联网构建机运行 `fetch`，把完整的 `downloads/` 作为只读输入传给新的构建。已有完整文件只做 SHA-256 和字节数校验。中断的 `.part` 文件在联网模式下仅接受严格匹配的 HTTP Range 续传。摘要异常会保留现场并报错。

```powershell
python -I -B -S $bootstrap fetch --work $work
if ($LASTEXITCODE -ne 0) { throw 'Fetch failed' }
python -I -B -S $bootstrap build --work E:/build/optional-replay --offline "$work/downloads" --packages $packages --vs-root $msvc
```

`--offline` 不请求缺失的输入。Windows 须能在本机验证 Python Software Foundation 的 Authenticode 签名。编译日志在 `build/fs.log` 和 `build/igs.log`。失败后保留现场，使用新的 `--work` 和已有的完整下载缓存重建。

用 `python -I -B -S scripts/optional-engines/bootstrap/test_bootstrap.py -v` 运行输入处理的离线单元测试。测试不依赖 GPU、编译器或真实下载。

## 锁定内容与边界

[inputs.lock.json](inputs.lock.json) 固定每个网络输入的 URL、字节数和 SHA-256。CPython 摘要取自 [3.12.7 嵌入包的 Sigstore 清单](https://www.python.org/ftp/python/3.12.7/python-3.12.7-embed-amd64.zip.sigstore)，同时检查解释器和 Python DLL 的签名。CUDA 工具仅使用 [12.8.1 官方归档清单](https://developer.download.nvidia.com/compute/cuda/redist/redistrib_12.8.1.json)中的 Windows nvcc 12.8.93、cudart 和 CCCL 12.8.90。PyPI 轮包取自各版本官方 JSON 中的文件及摘要，Torch 和权重采用验证记录中的摘要。GitHub 源码 ZIP 同时检查归档摘要和提交号，两个补丁以 LF 换行计算摘要，再按原始行号应用。上游若重新打包导致摘要改变，需要单独复核。

本地包按文件校验。CPython 头文件集合按相对路径的小写正斜线表示排序，逐项拼接 UTF-8 路径、单个零字节和文件 SHA-256 的 32 字节原始值，再取 SHA-256。构建专用的 Ninja 1.13.0、setuptools 75.8.0 和 packaging 24.2 位于 `tools/`，独立的 `build-python/` 不进入运行库。

可用输入为 `runtime/`、`py/`、`extra/`、`fs/`、`igs/`、`mu/` 和 `vggtmu.pt`。保留原始 Python 发行包元数据和许可、源码许可与通知、CPython 的 `LICENSE.txt`、编解码库和 `runtime/licenses/` 下的原文。构建目录内的 `python312._pth` 包括三套源码路径以便验证。打包阶段会生成自己的受限路径配置。

`verify` 仅用于已知可信的本机构建结果。它在只含 Windows 系统目录的 PATH 下运行私有解释器，核验 16 个发行包及许可、DLL 实际加载位置、扩展导入和权重摘要，报告产物大小与 SHA-256，不加载模型或调用 GPU。此流程复现固定输入、编译步骤与导入结果。PE 时间戳和编译路径可能导致二进制摘要变化。FlashSfM 构建 sm_75/80/86/89/90/100/120，InstantGS 构建 sm_80/86/89/90/100/120。构建时逐个核对扩展中实际嵌入的架构；这不等于对应实卡通过。FlashSfM 的静态 CUDA 运行库与 C++ 源文件统一使用静态 CRT（/MT），不再混用 /MD。分发前需单独审查第三方许可，尤其是 DINOv3 权重条款。
