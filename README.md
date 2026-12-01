## LajiOS

### 骨架

```
src/
├── main.rs            # 启动入口与内核主流程
├── console.rs         # kprintln! 宏与全局输出接口
├── sync/
│   └── spin_lock.rs   # 升级为带 RAII Guard 和关中断保护的自旋锁
├── drivers/
│   └── pl011.rs       # 独立出来的串口驱动
└── arch/
    └── aarch64/
        ├── boot.s     # 或 boot.rs (global_asm!)
        ├── trap.rs    # 异常向量表 (VBAR_EL1) 与异常处理入口
        └── regs.rs    # 系统寄存器读写封装 (CurrentEL, DAIF, ESR_EL1 等)
```

### 编译环境
使用'aarch64-unknown-none-softfloat'
```
rustup target add aarch64-unknown-none-softfloat
```
