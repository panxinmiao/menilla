[English](README.md)

# Menilla

Menilla 是基于 Myth Engine 开发的《魔兽世界》1.12.1（构建号 5875）原生客户端和离线世界查看器，使用 Rust 编写。项目派生自 Benilla，沿用其资源解析、Lua 界面运行时和网络协议，并接入 Myth 的原生渲染器。[Myth Engine](https://github.com/panxinmiao/myth) · [Benilla](https://github.com/samwhosung/benilla)

## 可以运行什么

| 程序 | 用途 |
| --- | --- |
| `menilla-worldview` | 用自由相机查看地形、建筑和角色动画，预览时段、天气和水面，或离屏出图。离线运行，无需服务器和账号。 |
| `menilla` | 从本地游戏数据加载原版登录界面，可连接兼容的 1.12.1 服务器。客户端兼容性仍在完善。 |

共享 Web 运行时为浏览器应用提供资源加载、Worker 和音频组件。Menilla 的独立查看器和联网客户端目前是原生桌面程序。

## 构建与运行

准备 Rust 1.98.1、平台所需的编译工具，以及你合法取得的 1.12.1 安装中的 `Data` 目录。Windows 需要 MSVC 构建工具，macOS 需要 Xcode 命令行工具，Debian 或 Ubuntu 需要 C 工具链、`pkg-config`、`libasound2-dev` 和 `libudev-dev`。[Rust 工具链](rust-toolchain.toml)

Cargo 会从 crates.io 下载 Myth Engine 0.4.0，并使用 `Cargo.lock` 中记录的依赖版本。[Myth Engine 0.4.0](https://crates.io/crates/myth-engine/0.4.0)

在 Menilla 仓库根目录运行。建议先体验离线查看器。

```sh
cargo run --release --locked --no-default-features -p menilla-worldview -- --data "/path/to/WoW/Data"
```

按住鼠标右键转动视角，W/A/S/D 移动，Q/E 下降和上升。查看器以只读方式打开游戏数据。固定相机、资源检查和离屏出图的用法见[查看器指南](docs/MENILLA.md#build-and-run)。

如果要体验联网客户端，运行以下命令并在登录界面设置兼容的服务器。将状态目录放在原版游戏安装目录之外。

```sh
cargo run --release --locked --no-default-features -p menilla -- --data "/path/to/WoW/Data" --state out/menilla-state
```

在 Windows 上把示例数据路径替换成类似 `"C:\Games\WoW\Data"` 的路径。构建出的程序分别为 `menilla-worldview.exe` 和 `menilla.exe`。

## 全屏性能

使用 Myth Engine 0.4.0 的 Menilla 在 Apple M5 Pro 上连接 VMaNGOS 测试服，在北郡全屏运行。垂直同步和应用限帧均已关闭，帧间隔按相邻两次 `present()` 返回计时。

| 全屏实际像素 | 呈现提交/秒 | 平均帧间隔 | P95 | P99 |
| --- | ---: | ---: | ---: | ---: |
| 3024×1898（原生全屏） | 256.3 | 3.90 ms | 4.31 ms | 6.01 ms |
| 1920×1200 | 284.2 | 3.52 ms | 3.91 ms | 4.74 ms |

[测试条件和分段结果](docs/MENILLA.md#live-northshire-performance)

## Menilla 如何使用 Myth

- `benilla-*` 读取 MPQ 补丁链，并解码地形、纹理和 M2/WMO 几何。网络协议、Lua 和 FrameXML 运行时也保留在这一层。
- `menilla-assets` 将解析出的模型、纹理和地形转换为 Myth 可用的资源，包括材质、骨架和动画片段。
- `menilla-world` 随相机移动加载地形和世界对象，通过 Myth 渲染和合成世界几何、骨骼动画、环境效果与界面。

联网客户端和离线查看器共用同一套世界渲染集成。[仓库结构](docs/MAP.md)

## 参与贡献

反馈问题时，请提供 Menilla 的提交、Myth 版本、操作系统和复现步骤。渲染问题请补充 GPU、渲染后端、地图、坐标和相机设置。提交前请移除账号及服务器凭据，避免将原版游戏文件附在 Issue 或补丁中。[贡献指南](docs/CONTRIBUTING.md)

## 许可与致谢

Menilla 的项目源码采用 MIT 或 Apache-2.0 双许可证。项目派生自 Benilla，保留上游版权及许可证声明。各依赖和组件的声明见其源码目录。[MIT](LICENSE-MIT) · [Apache-2.0](LICENSE-APACHE) · [上游来源](UPSTREAM.json) · [参考表来源](reference/README.md)

Menilla 在运行时读取用户本地安装的游戏数据，游戏数据适用其自身的使用条款。《魔兽世界》是 Blizzard Entertainment, Inc. 的商标。
