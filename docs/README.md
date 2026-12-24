# LajiOS 文档

根目录 [README](../README.md) 面向第一次接触项目的读者，介绍项目定位、核心特性、快速开始与 Native ABI 概览。本目录补充实现细节、格式规范与构建流程，便于继续开发和验证系统。

## 文档索引

| 文档 | 内容 | 适合什么时候读 |
| :--- | :--- | :--- |
| [roadmap.md](roadmap.md) | M6–M11 开发优先级、真机移植计划与验收条件 | 选择下一项开发任务或核对进度 |
| [architecture.md](architecture.md) | 启动流程、内存布局、异常与调度、能力句柄、VFS/IPC 的内部实现及当前边界 | 想修改内核、定位运行时问题 |
| [native-abi.md](native-abi.md) | 寄存器约定、系统调用语义、错误码、句柄权限与用户指针校验规则 | 编写用户态程序或新增系统调用 |
| [lajifs.md](lajifs.md) | `LajiFS` 磁盘镜像的字节级格式与 `disk.img` 生成规则 | 调整磁盘打包、增加磁盘文件 |
| [build-and-run.md](build-and-run.md) | `cargo xtask` 内部流程、QEMU 参数、启动日志、Shell 验证与排障 | 第一次运行项目或搭建开发环境 |
| [learning_route.md](learning_route.md) | 从零实现操作系统的学习路线，以及各阶段目标与当前代码的对应关系 | 按主题学习内核实现 |

## 推荐阅读顺序

1. 先读根目录 [README](../README.md) 的“快速开始”，把系统跑起来。
2. 按 [build-and-run.md](build-and-run.md) 的验证清单操作一遍 Shell。
3. 读 [architecture.md](architecture.md)，建立“启动 → 内存 → 异常 → 任务 → 能力/VFS → 用户态”的整体图景。
4. 要写用户程序时读 [native-abi.md](native-abi.md)；要改磁盘内容时读 [lajifs.md](lajifs.md)。
5. 想按主题系统学习时，按 [learning_route.md](learning_route.md) 的路线推进。

## 维护约定

- 文档中的系统调用号、错误码、句柄常量以 `crates/lajios-abi/src/lib.rs` 为唯一事实来源。
- 磁盘格式以 `xtask/src/mkfs.rs`（写入端）与 `kernel/src/fs.rs`（读取端）为准；双方不一致时先修代码，再同步本文。
- 构建命令、QEMU 参数以 `xtask/src/main.rs` 为准。
- 描述“当前状态”时，明确区分已实现、预留未启用与规划中，避免把规划写成现状。
