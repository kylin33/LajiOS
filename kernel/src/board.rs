use hal_aarch64::gic::{GicConfig, GicVersion};

#[derive(Copy, Clone)]
pub struct MmioRegion {
    pub start: usize,
    pub end: usize,
}

pub struct BoardConfig {
    pub name: &'static str,
    pub ram_end: usize,
    pub default_dtb_base: usize,
    pub uart_base: usize,
    pub gic: GicConfig,
    pub mmio_regions: &'static [MmioRegion],
}

#[cfg(not(feature = "board-rpi5"))]
static BOARD: BoardConfig = BoardConfig {
    name: "qemu-virt",
    ram_end: 0x4400_0000,
    default_dtb_base: 0x4000_0000,
    uart_base: 0x0900_0000,
    gic: GicConfig {
        version: GicVersion::V3,
        gicd_base: 0x0800_0000,
        gicc_or_gicr_base: 0x080A_0000,
        uart_irq: 33,
    },
    mmio_regions: &[
        MmioRegion { start: 0x0800_0000, end: 0x0801_0000 }, // GICD
        MmioRegion { start: 0x080A_0000, end: 0x081A_0000 }, // GICR
        MmioRegion { start: 0x0900_0000, end: 0x0900_1000 }, // PL011 UART
        MmioRegion { start: 0x0A00_0000, end: 0x0A00_4000 }, // VirtIO MMIO
    ],
};

#[cfg(feature = "board-rpi5")]
static BOARD: BoardConfig = BoardConfig {
    name: "raspberry-pi-5",
    ram_end: 0x1000_0000,
    default_dtb_base: 0,
    uart_base: 0x10_7D00_1000, // BCM2712 Debug UART (UART10, PL011)
    gic: GicConfig {
        version: GicVersion::V2,
        gicd_base: 0x10_7FFF_9000,
        gicc_or_gicr_base: 0x10_7FFF_A000,
        uart_irq: 153, // BCM2712 Debug UART SPI 121 (32 + 121)
    },
    mmio_regions: &[
        MmioRegion { start: 0x10_7D00_1000, end: 0x10_7D00_2000 }, // Debug UART (PL011)
        MmioRegion { start: 0x10_7FFF_8000, end: 0x10_8000_0000 }, // GIC-400 (GICD + GICC)
    ],
};

pub fn current() -> &'static BoardConfig {
    &BOARD
}