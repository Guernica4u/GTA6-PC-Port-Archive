# 面向 Radeon RX 7000 的 ReVIctory

[English](README.md) | **简体中文**

[![GitHub stars](https://img.shields.io/github/stars/VGLALALA/ReVictory-RDNA3?style=social)](https://github.com/VGLALALA/ReVictory-RDNA3/stargazers)
[![Discord](https://img.shields.io/badge/Discord-%E5%8A%A0%E5%85%A5-5865F2?logo=discord&logoColor=white)](https://discord.gg/X35VPawd8y)
[![QQ 群](https://img.shields.io/badge/QQ%E7%BE%A4-711944749-12B7F5?logo=tencentqq&logoColor=white)](#社区)

## 社区

- Discord：https://discord.gg/X35VPawd8y
- QQ 群：**711944749**

## Star 增长

[![Star History Chart](https://api.star-history.com/svg?repos=VGLALALA/ReVictory-RDNA3&type=Date)](https://star-history.com/#VGLALALA/ReVictory-RDNA3&Date)

这是 [ReVIctory](https://github.com/ReTerryDavis/ReVIctory) 的一个版本，针对
**AMD Radeon RX 7000 显卡**（RDNA 3：RX 7600 至 RX 7900 XTX）调优。它让你用
**自己的游戏副本**在 Windows PC 上运行该游戏的 Xbox Series 版本。

> **已删除 DLSS 5。** DLSS 5 移植（神经渲染、DLSS 超分和 DLSS 帧生成桥接）因性能太差已被删除：它通过 ZLUDA 运行 NVIDIA 的库，帧时间开销过大，帧时间也更不稳定。超分和帧生成请使用 AMD FSR。

> **本仓库及其下载中不包含任何游戏文件。** 你需要自己拥有 Xbox Series 版游戏
> 1.0.2.1 的副本，且其文件可在磁盘上读取。本项目与游戏的开发商或发行商无关联，
> 也未获其认可。

## 预期表现

在单台 PC 上测量：**Radeon RX 7900 XTX**、**Ryzen 7 9800X3D**、**32 GB 内存**、
Windows 11、**4K**（`3840×2160`，AMD FSR 3.1 Balanced `2258×1270`）。

### 已验证的锁定坐标 A/B 基准测试（关闭帧生成、关闭 DLSS 5、管线已预热）

在同一处重负载城镇坐标（`x=-2139.20, y=-5542.18, z=5.08, heading=8.8`，锁定正午
晴天，约 8,000–9,400 次绘制/帧，`PipeMaking=0`）进行 2 次运行的预热平均值：

| 指标 | 上一代 `ReVictory-RDNA3`（`0dd5d54`） | 上游原版（`74ff043`） | **本构建（`ReVictory-RDNA3`）** | **对比上一代（`0dd5d54`）** | **对比上游（`74ff043`）** |
|---|---:|---:|---:|---:|---:|
| **DXIL 着色器缓存（25,985 个着色器）** | 935.63 MiB（松散） | 765.99 MiB（打包） | **763.65 MiB**（打包） | **-172.0 MiB（-18.4%）** | **-2.33 MiB（-0.30%）** |
| **重负载城镇待机 — 平均 FPS** | 22.17 FPS | 29.80 FPS | **30.10 FPS** | **+7.93 FPS（+35.8%）** | **+0.30 FPS（+1.0%）** |
| **重负载城镇待机 — 帧时间** | 45.60 ms | 34.70 ms | **33.20 ms** | **-12.40 ms（-27.2%）** | **-1.50 ms（-4.3%）** |
| **重负载城镇待机 — CPU 准备** | 15.50 ms | 10.40 ms | **9.00 ms** | **-6.50 ms（-41.9%）** | **-1.40 ms（-13.5%）** |
| **重负载城镇待机 — Thin 停顿** | 9.20 ms | 4.60 ms | **4.10 ms** | **-5.10 ms（-55.4%）** | **-0.50 ms（-10.9%）** |
| **重负载城镇待机 — 槽位锁等待** | 20.05 ms | ~0.0 ms | **~0.0 ms** | **-20.0 ms（-100%）** | ~0 |
| **67 mph 流式巡航 — 平均 FPS** | 19.93 FPS | 23.40 FPS | **23.95 FPS** | **+4.02 FPS（+20.2%）** | **+0.55 FPS（+2.4%）** |
| **67 mph 流式巡航 — 帧时间** | 51.00 ms | 45.55 ms | **41.65 ms** | **-9.35 ms（-18.3%）** | **-3.90 ms（-8.6%）** |
| **67 mph 流式巡航 — CPU 准备** | 21.60 ms | 17.20 ms | **15.00 ms** | **-6.60 ms（-30.6%）** | **-2.20 ms（-12.8%）** |
| **67 mph 流式巡航 — Thin 停顿** | 13.55 ms | 8.55 ms | **7.60 ms** | **-5.95 ms（-43.9%）** | **-0.95 ms（-11.1%）** |
| **67 mph 流式巡航 — 槽位锁等待** | 36.80 ms | ~0.0 ms | **~0.0 ms** | **-36.8 ms（-100%）** | ~0 |
| **屏幕显示，AMD FSR 帧生成开启** | ~40–44 FPS | ~47–60 FPS | **~48–60+ FPS** | **流畅度提升 8–16 FPS** | **巡航干净 3.9 ms** |

完整的历史记录见 [docs/my-pc/README.md](docs/my-pc/README.md)。较慢的 RX 7000 显卡
帧数会少一些；如果你的卡吃力，请把 **Upscaler** 降到 *FSR Performance*。

## 此版本的不同之处

由 **VGLALALA** 维护——基于 **ReVIctory v0.5.0**，并在上游之外加入了原创的
**RDNA 3（RX 7000）** 和 **Ryzen X3D（Zen 5 AVX-512 / BMI2）** 优化：

- **原创的逆向工程 AVX-512 内核（`victory-recomp`，共 33 个函数）**：
  - **新增 `vic_SpatialSegmentCullAvx2`（`+0x2987e60`）**：从 `game_scarlett_master.exe`
    逆向而来（与 `vic_SpatialRadiusCullAvx2` 为孪生实现，共享 `+0x65f23a0` 处的
    8 KiB AVX2 压缩 LUT），并重新编译为**完整的 16 宽 AVX-512**，使用硬件
    `_mm512_mask_compressstoreu_*`（零 LUT 加载、零 `VPERMPS`、对被剔除的区块
    零存储）。
  - **升级 `vic_ClearBoundDescriptorSlots`（`+0x4da9ec0`）**：从 256 位 AVX2 升级为
    **512 位 AVX-512**（`vptestmq` + 位扫描），每周期扫描 64 字节（8 个指针），
    在空缓存行上零分支。
  - 完整的上游外科手术式重编译（`VICTORY_RECOMP=2`：描述符表填充器、常量环、
    Heap 0/2 显式 GPU-only 回读分类、绘制顶点流绑定、同步/MPMC/哈希/LOD/半径剔除）。
- **RDNA 3 着色器编译器优化（`victory-shader` + `victory-dxil`）**：
  - **为 RDNA 3（`gfx1100`）修复 `VICTORY_WAVE32_RELAX=1`**：此前在 AMD GPU 上启用
    Wave32 松弛会意外进入 NVIDIA 的双波分体 LDS 仿真分支（注入额外的
    `GroupMemoryBarrierWithGroupSync` 屏障和 LDS 交换！）。现在在原生 Wave64 GPU
    （RDNA 2/3/4）上，它只会把**零开销的半内着色器**松弛为 Wave32——从而释放
    **RDNA 3 的 2× 双发射 VALU**——同时让跨半/LDS 着色器继续使用硬件原生 Wave64。
  - **新的精确 DXIL 优化通道（`victory-dxil/src/bitcode/opt.rs`）**：`Sub(x,x)/Xor(x,x) -> 0`、
    冗余移位掩码消除（`(x >> 16) & 0xFFFF -> x >> 16`）、移位与 `Xor`/`Sub` 重关联、
    取反守卫 select 规范化（`Select(Xor(c,1), t, f) -> Select(c, f, t)`）、
    `v_cndmask` 比较折叠（`Cmp(NE, Select(c,1,0), 0) -> c`）、广义
    `Bitcast(Select(c, Bitcast(f), const))` 消除、无损的 `FpTrunc(FpExt(h)) -> h`、
    `IMax`/`IMin`/`UMax` + `Saturate`/`FAbs` 常量折叠，以及针对
    `VICTORY_LEGACY_MUL=data` + `VICTORY_NATIVE_FP16=1` 的有界
    `FpTrunc`/`FpExt` 有限性证明。
  - 在 **Extra GPU optimizations** 中默认启用 `VICTORY_SHADER_OPT=255`、
    `VICTORY_NATIVE_FP16=1`、`VICTORY_FAST_MATH=1`（`nsz|arcp`）、
    `VICTORY_F32_DENORM=ftz`、`VICTORY_WAVE32_RELAX=1` 和 `VICTORY_LEGACY_MUL=data`。
- **并行的 CPU 与内存改进**：
  - **PR #55（`VICTORY_BCPACK_FAST_BC7=1`）**：BMI2 `pext` 打包 BC7 纹理解码器
    （在 **Extra GPU optimizations** 中默认启用）。
  - **PR #51（`VICTORY_THIN_SPLIT=1`）与 `VICTORY_LANE_CORE=1`**：作为面向
    12–16+ 核 CPU 的可选开关；在 8 核 Ryzen 7 9800X3D 上的锁定 A/B 测试表明它们
    会减少 `ThinStallMs` 但增加游戏线程 CPU 争用，因此默认关闭。
  - **PR #48**（BAR 窗口保持在显存驻留线以下——修复纹理消失）、**PR #41**
    （4 MiB 根视图边界修复——修复载具车身变黑）和 **PR #50**（FSR Native AA
    100% 预设）。
- **已移除基于 ZLUDA 的功能**：DLSS 5 神经渲染、DLSS 超分和 DLSS 帧生成桥接通过 ZLUDA 运行 NVIDIA 的库，帧时间代价太大；超分和帧生成请使用 AMD FSR。

## 你需要准备

- [ ] 一块 **Radeon RX 7000** 显卡，并安装较新的
      [AMD Software: Adrenalin](https://www.amd.com/en/support/download/drivers.html)
      驱动。其他显卡或许可用，但本版本仅针对 RX 7000 调优和测试。
- [ ] **Windows 11**（Windows 10 需要 Microsoft 更新的 Direct3D 12，见
      [docs/README-upstream.md](docs/README-upstream.md)）。
- [ ] **32 GB 及以上内存**。
- [ ] C 盘**约 15 GB 可用空间**用于缓存。
- [ ] **你自己的游戏副本**（包含 `game_scarlett_master.exe` 的文件夹）。
- [ ] 建议：在 BIOS 中开启 **Smart Access Memory / Resizable BAR**。

## 安装步骤

步骤 1–4 只需做一次。首次大约需要一小时，大部分时间都在等待。

### 1. 增大 Windows 页面文件（一次）

游戏需要约 30 GB 内存。在 32 GB 内存下，Windows 还需要较大的页面文件，否则游戏
会内存不足而卡顿或崩溃。

1. 按 **Windows 键**，输入 **`advanced system settings`**，打开
   *查看高级系统设置*。
2. 在 **性能** 下点击 **设置...**，然后 **高级** 标签页，再点 **更改...**。
3. 取消勾选 **自动管理所有驱动器的分页文件大小**。
4. 点击 **C:** 盘，选择 **自定义大小**，初始大小填 **32768**，最大值填 **49152**。
5. 点击 **设置**，然后在每个窗口点 **确定**，并**重启 PC**。

### 2. 下载并解压

1. 前往 **[Releases 页面](https://github.com/VGLALALA/ReVictory-RDNA3/releases)**，
   下载最新的 `.zip`。
2. 右键 zip，选择 **全部解压缩...**，解压到任意位置。
3. 将解压出的 **`victory.exe`** 复制到**你的游戏文件夹**，与
   `game_scarlett_master.exe` 放在一起。

### 3. 准备着色器（一次，以及本版本或显卡驱动每次更新后）

1. 关闭浏览器、Discord 及其他大型程序。
2. 双击游戏文件夹中的 **`victory.exe`**。**ReVIctory 启动器**会打开。
3. 点击 **Translate** 并等待完成（数分钟）。
4. 点击 **Warm used** 并等待完成。

### 4. 游玩一次，然后应用 RX 7000 绘制距离

1. 点击 **Play**。首次启动较慢，显卡驱动构建所需内容时画面可能有一分钟看起来
   异常。这是正常的。
2. 当你能在游戏中四处走动后，**退出游戏**并关闭启动器。
3. 在步骤 2 解压出的文件夹中，点击地址栏，输入 **`powershell`** 并按 **回车**。
   在蓝色窗口中输入以下内容并按 **回车**：

   ```powershell
   powershell -ExecutionPolicy Bypass -File .\rx7000-settings.ps1
   ```

   它会显示 *"RX 7000 settings written"*。（以后如需撤销，在同一行末尾加上
   ` -Undo` 再运行。）

### 5. 游玩

双击 **`victory.exe`** 并点击 **Play**。就这样。以后只需这一步。

## FSR 3、FSR 4 Lite 还是 FSR 4？

在 RX 7900 XTX 上测量，站在同一位置（约每帧 5,400 次绘制），FSR Balanced 并开启
帧生成：

| 超分器 | 渲染帧数 | 帧时间 | 显卡占用 |
|---|---|---|---|
| **FSR 3**（3.1，默认） | **31.7 fps** | 31.5 ms | 96 % |
| **FSR 4 Lite**（第三方 beta，未包含） | **31.3 fps** | 31.9 ms | 97 % |
| **FSR 4**（AMD 官方） | 28.3 fps | 35.3 ms | 99 % |

- **在 RX 7000 上 FSR 4 会损失约 11% 的帧数**：这些显卡没有 FP8 单元，而 AMD 的
  FSR 4 正基于此设计。它比 FSR 3 好看，但更慢。
- **FSR 4 Lite** 看起来像 FSR 4，开销与 FSR 3 相近。它是他人制作的 beta
  （[fsr4-shader-performance-overrides](https://github.com/zgauthier2000/fsr4-shader-performance-overrides)，
  文件 `fsr4.1.2-lossy-beta1`），未签名，画面并不完全等同于 AMD 的（镜头转动时
  细线可能显得更暗，高速车辆可能产生残影）。使用方法：在游戏文件夹中新建名为
  **`fidelityfx`** 的文件夹，将
  `%LOCALAPPDATA%\revictory\fidelityfx-2.4.0` 中的文件复制进去，用 beta 的文件
  替换 `amd_fidelityfx_upscaler_dx12.dll`，然后在启动器中选择
  **FSR version: FSR 4**。删除该文件夹即可恢复。
- **FSR 3** 是默认值，因为它快且无需额外内容。

## 游戏内

| 按键 | 作用 |
|---|---|
| **F1** | ReVIctory 菜单：帧生成、帧率限制、FSR、光照等 |
| **F3** | 数值面板：每秒帧数、显卡占用 |
| **F6 / F7** | 间接光变暗 / 变亮（光追光照的替代方案） |

## 启动器设置说明

你无需更改任何内容：这些已是默认值。

| 设置 | RX 7000 取值 | 原因 |
|---|---|---|
| Upscaler | **FSR Balanced**（1270p 到 4K） | 限制帧数的是显卡；如果你的卡吃力，选 *FSR Performance* |
| FSR version | **FSR 3** | RX 7000 没有 FSR 4 硬件；AMD 的 FSR 4 可运行，但开销更大 |
| Frame generation | **开** | 屏幕帧数约翻倍 |
| Frame cap | **60 fps** | |
| Console | **Xbox Series X** | |
| Ray-traced lighting | **关** | 会使帧率减半 |
| Fast renderer、Larger streaming limits、Software page table | **开** | |
| Worker threads | **Auto** | 8 核处理器上绝不要用 *Max*：会卡顿 |
| Launch overrides | `VICTORY_CARD_AWAKE=0;VICTORY_TITLE_QUALITY=...` | RX 7000 调整项；保持不动 |

## 出问题时

| 问题 | 解决方法 |
|---|---|
| 身体缺失、尖刺形状、F3 显示 "Pipelines ... compiling" | 等一分钟，或关闭游戏并在启动器点击 **Warm used** |
| 帧率掉到 5-10 fps 并持续很久 | 将 **Worker threads** 改回 *Auto* |
| 运行一段时间后游戏关闭或严重卡顿 | 检查页面文件（步骤 1）；关闭其他大型程序 |
| 室内过亮或反射过强 | 按 **F6**，或 **F1** 的 *Lighting* 页面；或在 *Launch overrides* 中加入 `;VICTORY_REFLECT_STANDIN=0` |
| 更改设置后一切都不对 | 在启动器点击 **RESTORE DEFAULTS** |
| 其他问题 | 在启动器点击 **Logs**，查看 `launcher-output.txt` |

## 自行构建（进阶）

安装 [Rust](https://rustup.rs/) 和 Visual Studio Build Tools（*使用 C++ 的桌面
开发*），然后在此文件夹中：

```powershell
cargo build --locked --release -p victory
```

产物为 `target\release\victory.exe`。项目的其他一切内容（脚本、开关、工作原理、
光线追踪、工具）见原始 README：
[docs/README-upstream.md](docs/README-upstream.md)。

## 致谢

本版本基于 ReTerryDavis 的 [ReVIctory](https://github.com/ReTerryDavis/ReVIctory)，
后者又基于 Marvisak 的 [VIctory](https://github.com/Marvisak/VIctory) 及其 README
致谢的各个 fork 与人员（[docs/README-upstream.md](docs/README-upstream.md#credits)）。
RX 7000 调优由 **VGLALALA** 维护；标题 watchdog 开关来自
[Leonida Continued](https://github.com/ProjectLeonida/mandy)（GPL-3.0）。

## 许可证

GPL-3.0-or-later，与 VIctory 一致。见 [LICENSE](LICENSE)。启动器携带的 AMD
FidelityFX 文件属于 AMD，采用 MIT 许可证（见
[docs/asset-policy.md](docs/asset-policy.md)）。
