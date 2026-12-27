use alloc::vec::Vec;

const FDT_MAGIC: u32 = 0xd00d_feed;
const FDT_BEGIN_NODE: u32 = 1;
const FDT_END_NODE: u32 = 2;
const FDT_PROP: u32 = 3;
const FDT_NOP: u32 = 4;
const FDT_END: u32 = 9;

/// QEMU virt 默认 DTB 物理基址
pub const QEMU_VIRT_DTB_BASE: usize = 0x4000_0000;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PsciMethod {
    Hvc,
    Smc,
}

/// 在开启 MMU/内核堆前调用：仅校验魔数并读取 DTB 总长度
pub fn read_total_size(dtb_addr: usize) -> Option<usize> {
    if dtb_addr == 0 {
        return None;
    }
    let header = unsafe { core::slice::from_raw_parts(dtb_addr as *const u8, 8) };
    if read_be_u32(header, 0) != Some(FDT_MAGIC) {
        return None;
    }
    Some(read_be_u32(header, 4)? as usize)
}

pub struct DeviceTreeInfo {
    pub memory: Option<(u64, u64)>,
    pub virtio_mmio: Vec<usize>,
    pub cpu_count: usize,
    pub psci_method: Option<PsciMethod>,
}

fn read_be_u32(buf: &[u8], off: usize) -> Option<u32> {
    let bytes: [u8; 4] = buf.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_be_bytes(bytes))
}

fn read_be_u64(buf: &[u8], off: usize) -> Option<u64> {
    let bytes: [u8; 8] = buf.get(off..off + 8)?.try_into().ok()?;
    Some(u64::from_be_bytes(bytes))
}

fn align4(off: usize) -> usize {
    (off + 3) & !3
}

fn read_cstr(buf: &[u8], off: usize) -> Option<&str> {
    let tail = buf.get(off..)?;
    let len = tail.iter().position(|&b| b == 0)?;
    core::str::from_utf8(&tail[..len]).ok()
}

/// 解析位于物理地址 `dtb_addr` 的扁平设备树 (FDT)
pub fn parse(dtb_addr: usize) -> Result<DeviceTreeInfo, &'static str> {
    let header = unsafe { core::slice::from_raw_parts(dtb_addr as *const u8, 40) };
    if read_be_u32(header, 0) != Some(FDT_MAGIC) {
        return Err("Invalid FDT magic");
    }

    let total_size = read_be_u32(header, 4).ok_or("Missing totalsize")? as usize;
    let off_struct = read_be_u32(header, 8).ok_or("Missing off_dt_struct")? as usize;
    let off_strings = read_be_u32(header, 12).ok_or("Missing off_dt_strings")? as usize;
    let size_strings = read_be_u32(header, 32).ok_or("Missing size_dt_strings")? as usize;
    let size_struct = read_be_u32(header, 36).ok_or("Missing size_dt_struct")? as usize;

    let blob = unsafe { core::slice::from_raw_parts(dtb_addr as *const u8, total_size) };
    let structs = blob
        .get(off_struct..off_struct + size_struct)
        .ok_or("Invalid dt_struct range")?;
    let strings = blob
        .get(off_strings..off_strings + size_strings)
        .ok_or("Invalid dt_strings range")?;

    let mut info = DeviceTreeInfo {
        memory: None,
        virtio_mmio: Vec::new(),
        cpu_count: 0,
        psci_method: None,
    };

    let mut pos = 0;
    let mut is_memory_node = false;
    let mut is_virtio_mmio = false;
    let mut node_reg: Option<(u64, u64)> = None;
    let mut is_psci_node = false;

    while pos + 4 <= structs.len() {
        let token = read_be_u32(structs, pos).unwrap();
        pos += 4;

        match token {
            FDT_BEGIN_NODE => {
                let name = read_cstr(structs, pos).ok_or("Invalid node name")?;
                pos = align4(pos + name.len() + 1);
                is_memory_node = name.starts_with("memory@") || name == "memory";
                is_virtio_mmio = false;
                node_reg = None;
                is_psci_node = name == "psci";
            }
            FDT_END_NODE => {
                if is_memory_node {
                    if let Some(reg) = node_reg {
                        info.memory = Some(reg);
                    }
                } else if is_virtio_mmio {
                    if let Some((base, _size)) = node_reg {
                        info.virtio_mmio.push(base as usize);
                    }
                }
                is_memory_node = false;
                is_virtio_mmio = false;
                node_reg = None;
                is_psci_node = false;
            }
            FDT_PROP => {
                let val_len = read_be_u32(structs, pos).ok_or("Truncated prop len")? as usize;
                let name_off = read_be_u32(structs, pos + 4).ok_or("Truncated prop nameoff")? as usize;
                pos += 8;

                let val = structs.get(pos..pos + val_len).ok_or("Truncated prop value")?;
                pos = align4(pos + val_len);

                if let Some(prop_name) = read_cstr(strings, name_off) {
                    match prop_name {
                        "compatible" => {
                            if let Ok(s) = core::str::from_utf8(val) {
                                if s.split('\0').any(|c| c == "virtio,mmio") {
                                    is_virtio_mmio = true;
                                }
                            }
                        }
                        "device_type" => match read_cstr(val, 0) {
                            Some("memory") => is_memory_node = true,
                            Some("cpu") => info.cpu_count += 1,
                            _ => {}
                        },
                        "method" if is_psci_node => match read_cstr(val, 0) {
                            Some("hvc") => info.psci_method = Some(PsciMethod::Hvc),
                            Some("smc") => info.psci_method = Some(PsciMethod::Smc),
                            _ => {}
                        },
                        "reg" if val.len() >= 16 => {
                            let base = read_be_u64(val, 0).unwrap();
                            let size = read_be_u64(val, 8).unwrap();
                            node_reg = Some((base, size));
                        }
                        _ => {}
                    }
                }
            }
            FDT_NOP => {}
            FDT_END => break,
            _ => return Err("Unknown FDT token"),
        }
    }

    Ok(info)
}