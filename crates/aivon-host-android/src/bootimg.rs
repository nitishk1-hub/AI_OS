//! Android boot image surgery — the mechanism behind "support all devices".
//!
//! Strategy (see platform/android/README.md): instead of writing drivers
//! for every phone, AivonOS REUSES the device's stock kernel (which already
//! contains every vendor driver) and replaces only the ramdisk with the
//! AivonOS initramfs. This module parses Android boot images (v0/v1/v2 layout)
//! and repacks them with a new ramdisk, preserving kernel/second/dtb bytes
//! exactly.
//!
//! Sections are located by mkbootimg's alignment rules (each section starts
//! at a page boundary after the header), so we never need to trust the
//! address fields — only the sizes.
//!
//! v3/v4 (vendor_boot split, Android 13+) is detected and reported, not
//! silently mangled — that flow needs vendor_boot handling (future work).

use serde_json::{json, Value};

use aivon_core::{Capability, Tool, ToolError, ToolManifest};

const MAGIC: &[u8; 8] = b"ANDROID!";

#[derive(Debug, Clone)]
pub struct BootImageInfo {
    pub version: String,
    pub page_size: u32,
    pub header_size: u32,
    pub name: String,
    pub cmdline: String,
    pub kernel: Section,
    pub ramdisk: Section,
    pub second: Section,
    pub dtb: Option<Section>,
    pub total_size: u64,
}

#[derive(Debug, Clone)]
pub struct Section {
    pub offset: u64,
    pub size: u32,
}

fn rd_u32(b: &[u8], off: usize) -> u32 {
    let s: [u8; 4] = b[off..off + 4].try_into().unwrap_or([0; 4]);
    u32::from_le_bytes(s)
}

fn cstr(b: &[u8], off: usize, max: usize) -> String {
    let end = b[off..off + max].iter().position(|&c| c == 0).unwrap_or(max);
    String::from_utf8_lossy(&b[off..off + end]).trim_matches('\0').to_string()
}

fn align(v: u64, a: u32) -> u64 {
    let a = a as u64;
    (v + a - 1) / a * a
}

impl BootImageInfo {
    pub fn parse(bytes: &[u8]) -> Result<BootImageInfo, String> {
        if bytes.len() < 64 || &bytes[..8] != MAGIC {
            return Err("not an Android boot image (bad magic)".into());
        }
        let kernel_size = rd_u32(bytes, 8);
        let ramdisk_size = rd_u32(bytes, 16);
        let second_size = rd_u32(bytes, 24);
        let page_size = rd_u32(bytes, 36);
        if page_size == 0 || page_size > 65536 || page_size & (page_size - 1) != 0 {
            return Err(format!("implausible page_size {page_size}"));
        }
        let hdr_field = rd_u32(bytes, 40);

        // v3/v4 detection: ramdisk moved to vendor_boot (size 0) or an
        // oversized header; refuse rather than corrupt.
        if ramdisk_size == 0 && second_size == 0 {
            return Err(
                "v3/v4 vendor_boot layout detected (empty ramdisk+second) — use the vendor_boot flow (future work); this tool handles v0/v1/v2".into(),
            );
        }

        let version = if hdr_field == 0 {
            "v0".to_string()
        } else if ramdisk_size > 0 && hdr_field >= 512 {
            // v1 adds header_size/os_version/dt_size; v2 adds more fields.
            // Both share the section layout we walk, so one branch suffices.
            if rd_u32(bytes, 44) != 0 { "v2".to_string() } else { "v1".to_string() }
        } else {
            "v0".to_string()
        };

        // Section walk per mkbootimg alignment rules.
        let start = if hdr_field >= page_size { hdr_field as u64 } else { page_size as u64 };
        let mut off = align(start, page_size);
        let kernel = Section { offset: off, size: kernel_size };
        off = align(off + kernel_size as u64, page_size);
        let ramdisk = Section { offset: off, size: ramdisk_size };
        off = align(off + ramdisk_size as u64, page_size);
        let second = Section { offset: off, size: second_size };
        off = align(off + second_size as u64, page_size);
        let dtb = if (off as usize) < bytes.len() {
            Some(Section { offset: off, size: (bytes.len() as u64 - off) as u32 })
        } else {
            None
        };

        Ok(BootImageInfo {
            version,
            page_size,
            header_size: if hdr_field != 0 { hdr_field } else { page_size },
            name: cstr(bytes, 48, 64),
            cmdline: cstr(bytes, 112, 2048),
            kernel,
            ramdisk,
            second,
            dtb,
            total_size: bytes.len() as u64,
        })
    }

    pub fn json(&self) -> Value {
        json!({
            "version": self.version,
            "page_size": self.page_size,
            "header_size": self.header_size,
            "name": self.name,
            "cmdline": self.cmdline,
            "kernel": {"offset": self.kernel.offset, "size": self.kernel.size},
            "ramdisk": {"offset": self.ramdisk.offset, "size": self.ramdisk.size},
            "second": {"offset": self.second.offset, "size": self.second.size},
            "dtb": self.dtb.as_ref().map(|d| json!({"offset": d.offset, "size": d.size})),
            "total_size": self.total_size,
        })
    }
}

/// Replace the ramdisk section with `new_ramdisk` (already cpio, optionally
/// gz — bytes are embedded verbatim). Kernel/second/dtb are preserved
/// byte-for-byte. Returns the new image.
pub fn pack_ramdisk(bytes: &[u8], new_ramdisk: &[u8]) -> Result<Vec<u8>, String> {
    let info = BootImageInfo::parse(bytes)?;
    if info.ramdisk.size == 0 {
        return Err("image has no ramdisk section to replace".into());
    }
    if new_ramdisk.is_empty() {
        return Err("new ramdisk is empty".into());
    }

    let mut out = Vec::with_capacity(bytes.len() + new_ramdisk.len() as usize);
    // header, patched with the new ramdisk size
    let hdr_end = info.kernel.offset as usize;
    out.extend_from_slice(&bytes[..8]); // magic
    out.extend_from_slice(&info.kernel.size.to_le_bytes());
    out.extend_from_slice(&rd_u32(bytes, 12).to_le_bytes()); // kernel_addr kept
    out.extend_from_slice(&(new_ramdisk.len() as u32).to_le_bytes());
    out.extend_from_slice(&rd_u32(bytes, 20).to_le_bytes()); // ramdisk_addr kept
    out.extend_from_slice(&bytes[24..hdr_end]); // second..end of header verbatim

    // pad header region to the kernel section offset
    out.resize(hdr_end, 0);

    // kernel (verbatim)
    out.extend_from_slice(&bytes[info.kernel.offset as usize..][..info.kernel.size as usize]);
    out.resize(align(out.len() as u64, info.page_size) as usize, 0);

    // new ramdisk
    out.extend_from_slice(new_ramdisk);
    out.resize(align(out.len() as u64, info.page_size) as usize, 0);

    // second stage (verbatim, may be empty)
    if info.second.size > 0 {
        out.extend_from_slice(&bytes[info.second.offset as usize..][..info.second.size as usize]);
        out.resize(align(out.len() as u64, info.page_size) as usize, 0);
    }

    // dtb (verbatim, if present)
    if let Some(dtb) = &info.dtb {
        out.extend_from_slice(&bytes[dtb.offset as usize..][..dtb.size as usize]);
    }

    Ok(out)
}

// ---------------------------------------------------------------- bus tool

/// Bus tool for AI-driven device adaptation: inspect a stock boot.img and
/// repack it with the AivonOS ramdisk. Paths are workspace-relative (jailed).
pub struct AndroidBootTool {
    root: std::path::PathBuf,
}

impl AndroidBootTool {
    pub fn new(root: &std::path::Path) -> AndroidBootTool {
        AndroidBootTool { root: root.to_path_buf() }
    }

    fn resolve(&self, p: &str) -> Result<std::path::PathBuf, ToolError> {
        if p.starts_with('/') || p.contains("..") {
            return Err(ToolError::Denied("path must be workspace-relative, no '..'".into()));
        }
        Ok(self.root.join(p))
    }
}

impl Tool for AndroidBootTool {
    fn manifest(&self) -> ToolManifest {
        ToolManifest {
            name: "android.boot".into(),
            description: "Android device adaptation: inspect a stock boot.img (version, sections, cmdline) or pack one with the AivonOS ramdisk (keeps the vendor kernel + drivers; replaces only the ramdisk). Supports boot image v0/v1/v2; v3/v4 vendor_boot devices are reported, not mangled.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "op": {"enum": ["inspect", "pack"]},
                    "path": {"type": "string", "description": "workspace-relative boot.img path"},
                    "ramdisk": {"type": "string", "description": "workspace-relative AivonOS ramdisk (cpio or cpio.gz) for op=pack"},
                    "out": {"type": "string", "description": "output path for op=pack"}
                },
                "required": ["op", "path"]
            }),
            max_use: vec![Capability::Device { what: "android".into() }],
        }
    }

    fn required_for(&self, _args: &Value) -> Result<Vec<Capability>, ToolError> {
        Ok(vec![Capability::Device { what: "android".into() }])
    }

    fn invoke(&self, args: Value) -> Result<Value, ToolError> {
        let op = args.get("op").and_then(Value::as_str).unwrap_or("inspect");
        let path = args.get("path").and_then(Value::as_str).ok_or_else(|| ToolError::BadArgs("path required".into()))?;
        let file = self.resolve(path)?;
        let bytes = std::fs::read(&file).map_err(|e| ToolError::Io(format!("read {path}: {e}")))?;

        match op {
            "inspect" => {
                let info = BootImageInfo::parse(&bytes).map_err(ToolError::BadArgs)?;
                let mut v = info.json();
                v["path"] = json!(path);
                Ok(v)
            }
            "pack" => {
                let ram = args.get("ramdisk").and_then(Value::as_str).ok_or_else(|| ToolError::BadArgs("ramdisk required for pack".into()))?;
                let outp = args.get("out").and_then(Value::as_str).ok_or_else(|| ToolError::BadArgs("out required for pack".into()))?;
                let ramdisk = std::fs::read(self.resolve(ram)?).map_err(|e| ToolError::Io(format!("read ramdisk: {e}")))?;
                let packed = pack_ramdisk(&bytes, &ramdisk).map_err(ToolError::BadArgs)?;
                let outfile = self.resolve(outp)?;
                if let Some(parent) = outfile.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| ToolError::Io(e.to_string()))?;
                }
                std::fs::write(&outfile, &packed).map_err(|e| ToolError::Io(e.to_string()))?;
                let info = BootImageInfo::parse(&packed).map_err(ToolError::BadArgs)?;
                Ok(json!({
                    "ok": true,
                    "out": outp,
                    "bytes": packed.len(),
                    "note": "flash with: fastboot flash boot <file> (unlock bootloader first; data is wiped)",
                    "packed": info.json(),
                }))
            }
            other => Err(ToolError::BadArgs(format!("unknown op: {other}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synth_boot(page: u32, hdr: u32, ksize: u32, rsize: u32, ssize: u32, with_dtb: bool) -> Vec<u8> {
        let mut img: Vec<u8> = Vec::new();
        img.extend_from_slice(MAGIC);
        img.extend_from_slice(&ksize.to_le_bytes());
        img.extend_from_slice(&0x8000_u32.to_le_bytes());
        img.extend_from_slice(&rsize.to_le_bytes());
        img.extend_from_slice(&0x9000_u32.to_le_bytes());
        img.extend_from_slice(&ssize.to_le_bytes());
        img.extend_from_slice(&0xF000_u32.to_le_bytes());
        img.extend_from_slice(&0x1000_u32.to_le_bytes());
        img.extend_from_slice(&page.to_le_bytes());
        img.extend_from_slice(&hdr.to_le_bytes());
        img.extend_from_slice(&if hdr != 0 { 0x00060500_u32 } else { 0 }.to_le_bytes()); // os_version for v1+
        // name + cmdline + extra fields up to header end
        let hdr_end = if hdr >= page { hdr as usize } else { page as usize };
        img.resize(hdr_end, 0);
        img[48..52].copy_from_slice(b"test");
        let cmd = b"console=ttyHS0 root=/dev/ram0";
        img[112..112 + cmd.len()].copy_from_slice(cmd);
        // kernel section
        img.resize(align(img.len() as u64, page) as usize, 0xAA);
        let kstart = img.len();
        img.extend(std::iter::repeat(0x11).take(ksize as usize));
        // ramdisk
        img.resize(align(img.len() as u64, page) as usize, 0);
        let rstart = img.len();
        img.extend(std::iter::repeat(0x22).take(rsize as usize));
        // second
        img.resize(align(img.len() as u64, page) as usize, 0);
        let sstart = img.len();
        img.extend(std::iter::repeat(0x33).take(ssize as usize));
        // dtb
        if with_dtb {
            img.resize(align(img.len() as u64, page) as usize, 0);
            img.extend(std::iter::repeat(0x44).take(4096));
        }
        let _ = (kstart, rstart, sstart);
        img
    }

    #[test]
    fn inspect_v0() {
        let img = synth_boot(2048, 0, 4096, 1024, 0, false);
        let info = BootImageInfo::parse(&img).unwrap();
        assert_eq!(info.version, "v0");
        assert_eq!(info.kernel.size, 4096);
        assert_eq!(info.ramdisk.size, 1024);
        assert_eq!(info.kernel.offset, 2048);
        assert_eq!(info.ramdisk.offset, 2048 + 4096);
        assert!(info.dtb.is_none());
        assert!(info.cmdline.starts_with("console="));
    }

    #[test]
    fn inspect_v2_with_dtb() {
        let img = synth_boot(4096, 4096, 8192, 2048, 1024, true);
        let info = BootImageInfo::parse(&img).unwrap();
        assert!(info.version == "v1" || info.version == "v2");
        assert!(info.dtb.is_some());
        assert_eq!(info.second.size, 1024);
    }

    #[test]
    fn pack_preserves_kernel_replaces_ramdisk() {
        let img = synth_boot(4096, 0, 4096, 1024, 512, true);
        let new_ram = vec![0x55u8; 3000];
        let packed = pack_ramdisk(&img, &new_ram).unwrap();
        let info = BootImageInfo::parse(&packed).unwrap();
        assert_eq!(info.ramdisk.size, 3000);
        // kernel bytes preserved verbatim
        let ks = &packed[info.kernel.offset as usize..][..4096];
        assert!(ks.iter().all(|&b| b == 0x11));
        // new ramdisk present
        let rs = &packed[info.ramdisk.offset as usize..][..3000];
        assert!(rs.iter().all(|&b| b == 0x55));
        // dtb preserved
        assert!(info.dtb.is_some());
    }

    #[test]
    fn rejects_vendor_boot_layout() {
        let mut img = synth_boot(4096, 4096, 8192, 0, 0, false);
        let err = BootImageInfo::parse(&img).unwrap_err();
        assert!(err.contains("vendor_boot"));
        let _ = &mut img;
    }
}