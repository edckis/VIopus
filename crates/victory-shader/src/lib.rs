//! Xbox Series shaders to host shaders.
//!
//! An Xbox Series shader is a standard DXBC container ([`dxbc`]). Its `DXIL`
//! part ([`dxil`]) may carry Xbox additions around the LLVM bitcode: an
//! `XDAT` table before it indexing blobs after it, among them `xbop`
//! (compiler options) and the zlib-compressed GFX10 code. The bitcode may use
//! console-only intrinsics, so the GFX10 code is translated in general.

pub mod bvh;
pub mod dxbc;
pub mod dxil;
pub mod emit;
pub mod gfx10;
pub mod io;
pub mod ir;
pub mod native;
pub mod resource;
pub mod spill;
pub mod structure;

/// The version of what the translator makes, part of the key of every
/// cached translation (`victory-gpu`'s `shader_cache`): **bump it with any
/// change that changes the translation of a shader** (its DXIL or what the
/// host binds for it). Changes that do not (speed, diagnostics, tests,
/// shaders that did not translate before) leave it, and every shader
/// translated before is kept across the rebuild. `victory shaders`
/// translates again what an earlier build of the translator cached and says
/// how many came out different: if any did, the bump was due.
pub const TRANSLATOR_VERSION: u32 = 1;

pub use dxbc::{Container, FourCC, Part};
pub use dxil::{DxilProgram, ShaderKind, XboxExtras};
pub use native::{
    HwStage, NativeProgram, ResourceType, RootParam, RootType, UsedResource, native_programs,
};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ShaderError {
    #[error("not a DXBC container")]
    NotDxbc,
    #[error("malformed shader: {0}")]
    Malformed(&'static str),
    #[error("GFX10 code at {offset:#x}: {reason}")]
    Isa { offset: usize, reason: &'static str },
    /// Valid code the translator cannot handle yet: an opcode name or a construct.
    #[error("GFX10 code at {offset:#x}: {what} is not supported")]
    Unsupported { offset: usize, what: &'static str },
}

/// LOCAL TESTING ONLY (branch re-pool, port plan 0.2): instruction counts of
/// console programs. `VICTORY_COUNT_LIST=<file of .cdxil paths>`; run with
/// `cargo test -p victory-shader --release --lib local_count -- --ignored --nocapture`.
#[cfg(test)]
mod local_count {
    #[test]
    #[ignore]
    fn count_console_instructions() {
        let list = std::fs::read_to_string(std::env::var("VICTORY_COUNT_LIST").unwrap()).unwrap();
        for path in list.lines().filter(|l| !l.is_empty()) {
            let Ok(data) = std::fs::read(path) else { continue };
            let Ok(c) = crate::dxbc::Container::parse(&data) else { continue };
            let Some(part) = c.part(crate::dxbc::FourCC::DXIL) else { continue };
            for p in crate::native::native_programs(part.data).unwrap_or_default() {
                let Ok(ins) = crate::gfx10::decode(&p.code) else { println!("{path}\t{:?}\tdecode failed", p.stage); continue };
                let hints = ins.iter().filter(|i| i.name().is_some_and(|n| n.starts_with("s_waitcnt") || n == "s_nop" || n.starts_with("s_inst_prefetch") || n.starts_with("s_clause"))).count();
                println!("{path}\t{:?}\t{}\t{}\t{}", p.stage, ins.len(), ins.len() - hints, p.vgprs);
                if std::env::var_os("VICTORY_COUNT_NAMES").is_some() {
                    for i in &ins {
                        println!("    {:5x} {} {:08x?}", i.offset, i.name().unwrap_or("?"), i.words);
                    }
                }
                if std::env::var_os("VICTORY_COUNT_FAMILIES").is_some() {
                    let mut f = std::collections::BTreeMap::<&str, usize>::new();
                    for i in &ins {
                        let n = i.name().unwrap_or("?");
                        let k = if n.starts_with("s_waitcnt") || n == "s_nop" || n.starts_with("s_clause") || n.starts_with("s_inst_prefetch") {
                            "hint"
                        } else if n.starts_with("s_load") || n.starts_with("s_buffer_load") {
                            "scalar load"
                        } else if n.starts_with("s_cbranch") || n.starts_with("s_branch") || n.contains("saveexec") {
                            "branch/exec"
                        } else if ["buffer_", "global_", "image_", "scratch_", "flat_"].iter().any(|p| n.starts_with(p)) {
                            "memory"
                        } else if n.starts_with("ds_") {
                            "lds"
                        } else if n.starts_with("s_") {
                            "scalar alu"
                        } else {
                            "vector alu"
                        };
                        *f.entry(k).or_default() += 1;
                    }
                    println!("  families {f:?}");
                }
            }
        }
    }
}
