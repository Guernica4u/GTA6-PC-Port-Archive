# ReVictory-RDNA3

[![GitHub stars](https://img.shields.io/github/stars/VGLALALA/ReVictory-RDNA3?style=social)](https://github.com/VGLALALA/ReVictory-RDNA3/stargazers)
[![Discord](https://img.shields.io/badge/Discord-join-5865F2?logo=discord&logoColor=white)](https://discord.gg/X35VPawd8y)
[![QQ group](https://img.shields.io/badge/QQ%20群-1137057759-12B7F5?logo=tencentqq&logoColor=white)](#社区)

[English](README.md) · **简体中文**

用**你自己的游戏副本**，在 Windows PC 上运行这款游戏的 Xbox Series 版本，专门针对 AMD Radeon RX 7000 显卡（RDNA 3）调优。

本项目建立在 [larp](https://github.com/gamingwithhomie/larp) v1.1.6 之上：

- **来自 larp：** 图形层、着色器翻译器、流式内存、光线追踪和替换着色器。
- **来自 ReVictory：** 启动器、游戏内菜单、作弊和工具。

两者合成**一个程序：`ReVictory-RDNA3.exe`**。从 v3 起的版本基于 larp；v1、v2 是 ReVictory 自己的引擎。

> **本仓库不包含任何游戏文件、代码或素材。** 你需要自己的游戏副本。本项目与游戏的开发商和发行商无关，也未获其认可。

- [性能](#性能)
- [你会得到什么](#你会得到什么)
- [我们对 larp 做了哪些改动，为什么更快](#我们对-larp-做了哪些改动为什么更快)
- [配置要求](#配置要求)
- [安装和游玩](#安装和游玩)
- [游戏内按键](#游戏内按键)
- [启动器](#启动器)
- [文件和文件夹](#文件和文件夹)
- [从源码构建](#从源码构建)
- [社区](#社区) · [致谢](#致谢) · [许可证](#许可证)

## 性能

在 RX 7900 XTX、Ryzen 7 9800X3D、32 GB 内存的电脑上测得。其他对比见[测试结果](#测试结果)。

**对比 larp v1.3.0 原版（2026-12-09）：**

- 两个版本都是直接下载的正式版：ReVictory-RDNA3 v3.8.1 和 larp 的 [v1.3.0 AMD FULL](https://github.com/larpcity/larp/releases/tag/v1.3.0) 包。
- 设置：FSR 3.1，内部 1440p，输出 4K，帧生成关，同一份存档；角色站在同一位置，两个版本交替各测 3 轮。

| 版本 | 平均帧率（第 1 / 2 / 3 轮） | 平均 | 最慢的 5 秒 |
|---|---:|---:|---:|
| **ReVictory-RDNA3 v3.8.1** | **40.8 / 40.2 / 40.0** | **40.3** | **37.8** |
| larp v1.3.0 AMD | 37.5 / 38.0 / 37.4 | 37.7 | 35.4 |

平均帧率 **高 7%**，ReVictory 最慢的一轮也比 larp 最快的一轮快。

## 你会得到什么

- **一个文件。**
  - `ReVictory-RDNA3.exe` 里包含启动器、larp 的运行时和命令行功能。
  - 正式版里还打包了 D3D12 Agility SDK 运行时、AMD FidelityFX、NVIDIA DLSS 和全部替换着色器，第一次启动时写到程序旁边。
  - 不需要另外安装 Visual C++ 运行库。
- **启动器：** ReVictory 的窗口。功能有存档档案、显卡检测、Agility SDK 检查、页面文件设置助手，larp 的选项也都做成了简单的选项。
- **统一风格的游戏内界面：**
  - **F1**：侧边菜单。
    - **设置**页：larp 的选项，游戏中即可修改。
    - **作弊**页：车辆、金钱、无敌、永不通缉、天气、时间、服装、关系和犯罪档案。
    - 测试工具：传送、加速、飞行、免伤。
  - **F3**（或 larp 的 F9）：性能面板。
  - larp 的 F10 菜单和各个面板也换成了同样的风格。
- **larp v1.1.6 的全部功能：**
  - FSR 4 / 3.1 和 DLSS 超分辨率及帧生成
  - 硬件光线追踪
  - 鼠标键盘、DualSense / DualShock 手柄
  - HDR10
  - 电话通话音频修复
  - 等等

## 我们对 larp 做了哪些改动，为什么更快

引擎是 larp v1.1.6-amd。我们对 larp 自身文件的改动很少，并且单独存放，所以以后 larp 更新仍然能合并进来。

### 游戏中卡顿大幅减少（主要提升）

- **画过的管线会一直保留**（`pipeline/used.rs`、`make.rs`）。
  - **原版的做法：** 原版 larp 启动时会用磁盘缓存把所有管线建一遍。为了省内存，暂时没有被绘制用到的管线随后会被释放。
  - **原版为什么卡：** 之后第一次再用到某条管线时，绘制线程必须停下来重建它。在 AMD 驱动上每条要 70–300 毫秒；进入游戏世界时一次要用到几千条，会卡好几秒。
  - **我们的做法：**
    - 把每条被绘制用到过的管线记进 `drawn-pipelines.txt`（v3.7 起；之前是我们自己的 `used-pipelines.txt`，会自动迁移一次），下次启动时把它们建好并**保留**。
    - 只有之前从没画过的管线才可能卡一次，而且只卡一次。
- **热启动更快**（`pipeline/host.rs`、`blobs.rs`）。
  - 相同的根签名只创建一次并共享。原版是每条管线都向驱动要一个。
  - 着色器代码就地计算哈希，不再先复制一份。
  - 管线列表在菜单批次和世界批次建完后立刻保存，不再只在正常退出时保存。这样即使崩溃，下次启动也不用重新编译。
- 启动器里新增**构建管线**按钮（设置 → 游戏）：把已知的全部管线建一遍后退出。适合在更新驱动或程序之后使用。

### 内存

- **计算可用提交内存时，把页面文件还能扩展的空间也算进去**（`commit.rs`、`shadow.rs`）。
  - **原版的做法：** larp 按剩余物理内存决定何时释放闲置的游戏内存。
  - **问题：** 有些电脑先用完的是提交上限，而不是物理内存。有一次运行只剩 216 MB 可提交，物理内存却还有 43 GB 空闲，结果每次分配都失败。
  - **我们的做法：** 改为取"剩余物理内存"和"剩余可提交内存"中较小的那个。计算可提交内存时，也算上页面文件还能扩展多少。

### 更少的额外开销

- **作弊功能不用时零开销。** 作弊挂在游戏任务队列里的钩子会直接返回。只有在以下情况它才工作：
  - 打开了需要它的作弊（无敌、永不通缉、无限弹药、载具无敌）；
  - 或者打开了 F1 菜单。
- **单文件。**
  - C/C++ 运行库静态链接进程序。
  - D3D12、FidelityFX、DLSS 和全部替换着色器打包进 exe，包括 24 GB 显卡要用的 86 个宽描述符堆版本。
- **AMD 显卡也能选 FSR 版本。** 启动器里"FSR 4 / FSR 3.1"的选择现在会真正传给游戏（`LARP_FSR_VERSION`）。原来 AMD 显卡上没有这个选项。

### 测试工具

- `LARP_FRAMETIMES=<文件>`：记录每一帧的间隔时间，用来精确计算 1% 和 0.1% 低帧。
- **按类型记录等待：**
  - 等待类型包括在本线程建管线、在其他线程建管线、等 GPU 栅栏、等锁等等。
  - 记录和帧时间写在一起。
  - 每条让画面等待的管线都会记一行 `pipeline: made on the drawing thread (a hitch)`。
- `scripts\bench-larp.ps1`、`bench-v2.ps1`、`bench-stats.ps1`：用固定设置、按脚本路线自动测试。

### 测试结果

与 larp v1.3.0 的对比见[性能](#性能)。以下是其他测试。

**测试条件：**

- **硬件：** RX 7900 XTX，Ryzen 7 9800X3D，32 GB 内存。
- **设置：** Series X 模式，60 帧上限，光线追踪开，帧生成关。
- **超分：** FSR 4.1.2 性能档，内部 1920x1088，输出 3840x2160。这是不设置超分时 larp 的默认值，所有对比的版本都一样。启动器自己的默认（游戏自带超分）和 FSR 3.1 都没有用在这些测试里。
- **缓存：** 所有版本用同一份已预热的缓存。
- **路线：** 脚本控制角色冲刺进入剧情，同时镜头转动。

**指标说明：**

- **1% / 0.1% 低帧：** 最慢的 1% 和 0.1% 帧的平均值，换算成帧率。
- **p99：** 99% 的帧都不超过的帧时间。

完整表格见 [docs/bench-2026-12-06.md](docs/bench-2026-12-06.md)。

**对比 [larp-amd](https://github.com/iceboerg00/larp-amd) 4.2：**

- larp-amd 用的是它最新的正式版，从源码编译，只加了帧时间记录。
- 两个版本交替测试，角色在第 120 秒开始奔跑。

| 版本 | 平均帧率 | 1% 低帧 | 0.1% 低帧 | p99 | 最长一帧 | 超过 100 毫秒的帧 |
|---|---:|---:|---:|---:|---:|---:|
| larp-amd 4.2，第 1 次 | 38.4 | 10.1 | 1.8 | 34.8 毫秒 | 2193 毫秒 | 3 |
| larp-amd 4.2，第 2 次 | 35.9 | 23.6 | 17.4 | 36.3 毫秒 | 67 毫秒 | 0 |
| **ReVictory-RDNA3 v3，第 1 次** | **39.6** | **28.2** | **20.9** | **32.3 毫秒** | **51 毫秒** | **0** |
| **ReVictory-RDNA3 v3，第 2 次** | **42.1** | **26.4** | **15.8** | **32.2 毫秒** | **112 毫秒** | **1** |

- **速度：** 两次测试中，v3 的平均帧率都更高（+3% 和 +17%），1% 低帧也都更高（+12% 和 +179%）。
- **卡顿：** larp-amd 第 1 次出现了一次 2.2 秒的卡顿。在这张卡上 larp-amd 还会打开它给 RX 6000 准备的兼容措施（日志里把它识别成"RDNA 2"），这会让它慢一些。
- **第一次尝试：** larp-amd 第一次尝试时，在进入剧情的加载过程中自己退出了。

在站立测试点上，ReVictory v2（我们的旧引擎）平均 18.1 帧，v3 平均 43.8 帧。

### 试过但放弃的方案

以下方案都在同一条路线上实测过，在这张显卡上都没有带来提升：

- **重写着色器：**
  - 去掉 `precise` 重新编译替换着色器：帧率没有变化。
  - 手写最重的那个绘制（每帧 2.8 毫秒）：2.82 对比 2.84 毫秒。它的耗时不在运算本身。
- **等不到管线时跳过一次绘制：** 卡顿反而更严重，因为被跳过的绘制回来时要等更久。
- **在后台把全部管线都建好：** 3 分钟只建了不到 1 万条（总共约 8 万条），平均帧率从 45 降到 39。原因是 AMD 驱动一次只能建一条。当时默认关闭，v3.7 已删除这个开关。

## 配置要求

- Windows 10 或 11，64 位
- 支持 Direct3D 12、着色器模型 6.6 的显卡。在 RX 7900 XTX（24 GB）上调优，其他显卡和 larp 一样能用。
- 32 GB 内存，建议把页面文件设大一些（启动器里的**页面文件设置**可以帮你）
- 你自己的游戏副本（`game_scarlett_master.exe` 及其文件）

## 安装和游玩

### 一键安装

下载 `ReVictory-RDNA3.exe` 并双击。第一次启动会打开**安装向导**（中文 / English），帮你完成：

1. **检查电脑**：Windows、显卡和驱动（版本和日期）、内存、虚拟内存、处理器、磁盘。虚拟内存有**修复**按钮，并提供驱动下载页和 AMD 软件的链接。
2. **找到游戏**：你自己副本里的 `game_scarlett_master.exe`。
3. **安装**到单独的文件夹（默认 `C:\Games\ReVictory-RDNA3`）。它会创建桌面和开始菜单快捷方式，为它设置高性能显卡，并让启动器指向游戏。
4. **写出完整教程**：硬件、AMD 软件和 Windows 设置、第一次启动、推荐设置、故障排除。仓库里的 [apps/larp/assets/guide.html](apps/larp/assets/guide.html) 是同一份教程。

随时可以用 `ReVictory-RDNA3.exe setup` 再次运行向导。下面是手动安装的同样步骤。

### 第一次安装

1. **准备好你自己的游戏副本**：一个包含 `game_scarlett_master.exe` 和其他文件的文件夹，例如 `D:\game\`。本程序不附带任何游戏内容。
2. **更新显卡驱动**：AMD 用户装最新的 Adrenalin 驱动。更新驱动后着色器要重新编译，所以请在第一次启动之前更新，不要之后再更新。
3. **下载 `ReVictory-RDNA3.exe`**：在 [Releases](https://github.com/VGLALALA/ReVictory-RDNA3/releases/latest) 下载，只需要这一个文件。
4. **单独放进一个文件夹**，例如 `C:\Games\ReVictory\`。
   - 不要放在 Program Files 里，因为它要在旁边写文件。
   - 也不要放在游戏文件夹里，除非你想让它自动找到游戏。
5. **启动它。**
   - 程序没有签名，Windows SmartScreen 可能会拦截：点 **更多信息 → 仍要运行**。
   - 第一次启动会在旁边写出 `D3D12\`、`fsr\`、`dlss\` 和 `shader-replace\`，大约一秒钟。
6. **指定游戏位置**：在 **设置 → 游戏** 里点 **浏览**，选择你的 `game_scarlett_master.exe`。
7. **设置页面文件**（推荐）：在 **设置 → 引擎** 里点 **页面文件设置**，按提示操作。这款游戏按主机的 16 GB 共享内存设计，页面文件太小是"玩一会儿就崩溃"最常见的原因。
8. **选择设置**。RX 7000 显卡推荐：

   | 设置 | 推荐 |
   |---|---|
   | 主机模式 | Series X |
   | 输出分辨率 | 你显示器的分辨率（4K、1440p、3440×1440 等） |
   | 帧率上限 | 60 |
   | 超分辨率 | 质量或平衡 |
   | 超分引擎 | FSR 3.1（默认，最快）或 FSR 4（更清晰，在 RX 7000 上约慢 11%） |
   | 帧生成 | 想要最低操作延迟就关；帧率在 40 以上、想要画面更顺就开（FSR 2 倍） |

9. **点击开始游戏。**
   - 第一次启动要编译游戏的着色器和管线。缓存为空时可能需要 20–30 分钟，请保持窗口打开，等它完成。
   - 之后启动会直接用缓存，一两分钟就能进菜单。

### FSR 3、FSR 4 还是 FSR 4 Lite？

AMD 显卡**默认使用 FSR 3.1**，FSR 4 可以在启动器的"超分引擎"里选择。

在 RX 7900 XTX 上实测：FSR 平衡档，关帧生成，跑图路线，各跑 2 次。

| 超分 | 平均帧率 | 1% 低帧 | 中位帧时间 | 对比 FSR 3.1 |
|---|---|---|---|---|
| **FSR 3.1**（默认） | **44.8** | **34.2** | 22.4 毫秒 | — |
| **FSR 4 Lite**（第三方测试版，不附带） | **43.6** | 33.7 | 23.0 毫秒 | −2.6% |
| **FSR 4**（AMD 官方 4.1.2） | 39.9 | 26.2 | 25.2 毫秒 | −11% |

- **FSR 4：** 画面更好，但 RX 7000 没有 FP8 单元，帧率会损失约 11%。
- **FSR 4 Lite：** 画面接近 FSR 4，开销和 FSR 3 差不多。
  - 它是别人做的测试版（[fsr4-shader-performance-overrides](https://github.com/zgauthier2000/fsr4-shader-performance-overrides)，文件 `fsr4.1.2-lossy-beta1`），没有签名。
  - 画面和 AMD 原版不完全一样：转动镜头时细线可能变暗，快速移动的车可能有残影。
- **使用 FSR 4 Lite 的步骤：**
  1. 在游戏文件夹（`game_scarlett_master.exe` 所在的文件夹）里新建一个名为 **`fidelityfx`** 的文件夹。
  2. 把 `ReVictory-RDNA3.exe` 旁边 **`fsr\`** 文件夹里的文件复制进去。
  3. 用测试版的文件替换 `amd_fidelityfx_upscaler_dx12.dll`。
  4. 在启动器里选择 **超分引擎：FSR 4**。摘要会显示"FSR 4（自备版本）"。

  删除这个文件夹即可恢复为自带的 FSR。

### 第一个小时

- **新地点可能卡一下：** 第一次游玩时，第一次进入的地方可能会因为建管线而卡一下。这些管线会被记录（`drawn-pipelines.txt`），下次启动起就一直保留，同一个地方不会再卡。
- **更新后先构建管线：** **更新驱动或新版本**之后，在 **设置 → 游戏** 里点一次 **构建管线**。它会启动游戏、建好所有已知管线后退出，这样第一次正式游玩就很流畅。

### 更新

用新的 `ReVictory-RDNA3.exe` 替换旧的即可。

- 存档、设置和缓存都在 `%LOCALAPPDATA%` 下，不会丢。
- exe 旁边的文件夹如果新版本有变化，会自动重写。

### 遇到问题

- **崩溃或自动关闭：**
  1. 运行 `ReVictory-RDNA3.exe zip-logs`，日志会打包成一个 zip，里面的用户名会被去掉。
  2. 把 zip 发到 Discord 或 GitHub issue，并写上你的显卡型号和驱动版本。
- **第一次启动卡住不动：** 编译着色器时看起来可能像卡住了。关掉之前先在任务管理器里看看 CPU 是否在忙。
- **内存不足 / 玩几分钟就崩：**
  - 检查页面文件（第 7 步）。
  - 降低输出分辨率或超分档位。
- **更新后卡顿：** 用 **构建管线**（见上文）。

## 游戏内按键

| 按键 | 作用 |
|---|---|
| **F1** | ReVictory 侧边菜单：设置和作弊页（Esc 关闭；打开时游戏收不到输入） |
| **F3** / **F9** | 性能面板 |
| **F10** | larp 的设置菜单 |
| **Alt+Enter** | 无边框全屏 |
| 窗口内**左键单击** | 鼠标视角（鼠标键盘模式）；**F10** 或 **Alt+Tab** 释放鼠标 |

菜单里的**退出游戏**和**重启游戏**会走游戏自己的退出流程，所以会先存档。重启会从启动器重新开始。

## 启动器

| 页面 | 内容 |
|---|---|
| **开始** | 存档档案、显示和状态一览、开始游戏 |
| **设置 → 显示** | 输出分辨率（larp 支持的尺寸：4K 到 720p，以及 3440×1440）、帧率上限（30 / 40 / 60）、无边框、主机模式（Series X 或 S）、隐藏光标 |
| **设置 → 超分辨率** | 超分档位（质量到超级性能、原生）、FSR 4 或 FSR 3.1、帧生成（FSR 2 倍；NVIDIA 显卡上 DLSS 2 到 4 倍） |
| **设置 → 引擎** | 按显卡套用默认值、日志文件夹、页面文件设置 |
| **设置 → 游戏** | 游戏路径、跳过片头、按键提示、清除缓存、构建管线 |
| **设置 → 键盘与鼠标** | 操作方式（自动、键鼠、手柄）、鼠标灵敏度、反转 Y 轴、反转滚轮、载具镜头自动回正、键盘驾驶，以及全部按键绑定（点击按键，再按下新键） |
| **档案** | 存档档案：新建、复制、重命名、删除、打开文件夹；**存档位置**可以把存档、档案和设置放到你选的文件夹（可把现有的复制过去）；**导入 Xbox 存档**把从 Xbox 导出的存档（存档工具导出的 `.zip`，或其文件夹里的 `container-index.json`）导入当前档案，导入前会先备份 |
| **中文 / EN**（顶栏） | 启动器切换为简体中文或英文 |

**几点说明：**

- 启动器里选的帧率上限、超分和帧生成只决定游戏启动时的设置，游戏中仍可在 F1 或 F10 修改。在游戏里改过的设置，下次打开启动器时会显示出来。
- 按键绑定和鼠标设置保存在 `%LOCALAPPDATA%\revictory\controls.ini`，游戏内 F10 的控制页面编辑的也是这个文件。

启动器会把你的选择转换成 larp 的开关，例如 `LARP_UPSCALER`、`LARP_FRAME_GENERATION`、`LARP_RESOLUTION`。其他开关可以直接按行输入，例如 `LARP_HDR=1`。全部开关见 [environment-variables.md](docs/environment-variables.md)。

## 文件和文件夹

| 位置 | 内容 |
|---|---|
| `ReVictory-RDNA3.exe` 旁边 | `D3D12\`、`fsr\`、`dlss\`、`shader-replace\`（由程序写出，删掉也没关系） |
| `%LOCALAPPDATA%\revictory\data\<TitleId>\saves` | 你的存档（存档档案在 `save-profiles\` 下） |
| `%LOCALAPPDATA%\revictory\data\<TitleId>\settings.ini` | larp 的设置 |
| `%LOCALAPPDATA%\revictory\launcher.txt`、`overlay.txt` | 启动器和侧边菜单的选择 |
| `%LOCALAPPDATA%\revictory\logs\launcher-output.txt` | 上一次运行的输出（更早的是 `.1` 到 `.5`） |
| `%LOCALAPPDATA%\larp\cache` | 着色器和管线缓存（启动器里的**清除缓存**） |

## 从源码构建

**需要：**

- Windows 10/11 64 位
- [Rust](https://rustup.rs/)，版本固定在 `rust-toolchain.toml`
- Visual Studio 2022 C++ 生成工具
- Windows SDK

```powershell
cargo build --release -p larp
```

生成 `target\release\ReVictory-RDNA3.exe`，它会使用旁边的 `D3D12\`、`fsr\`、`dlss\` 和 `shader-replace\` 文件夹。要把这些文件夹打包进 exe（正式版做法），把它们放在仓库外的一个文件夹里，并用环境变量指定：

```powershell
$env:REVICTORY_BUNDLE_DIR = 'C:\path\to\bundle'
cargo build --release -p larp
```

**检查：**

- `cargo clippy --workspace --all-targets`
- `cargo test`
- `cargo xtask policy`：确保仓库里没有任何游戏内容。

## 社区

- Discord：https://discord.gg/X35VPawd8y
- QQ 群：**1137057759**

## 致谢

- **[larp](https://github.com/gamingwithhomie/larp)**：gamingwithhomie 及贡献者（GPL-3.0-or-later），本项目所基于的引擎。
- **[VIctory](https://github.com/Marvisak/VIctory)**：Marvisak 及贡献者（GPL-3.0-or-later），larp 和 ReVictory 都源自它。
- **[Darner](https://github.com/tyr0nsur/Darner)** 和 **[XCL](https://github.com/ivall/xcl)**，按 larp 的致谢。
- ReVictory 的贡献者，以及报告问题的测试者。
- 第三方组件（AMD FidelityFX、NVIDIA DLSS、D3D12 Agility SDK、egui 等）：[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。

## 许可证

GPL-3.0-or-later，与 larp 和 VIctory 相同。见 [LICENSE](LICENSE)。
