//! `XboxBvhBuilder.dll`, the title's own ray-tracing structure builder:
//! watched, not replaced (`VICTORY_BVH_LOG=1`). Every export the title
//! imports is served here and passed on to the title's DLL unchanged; on
//! the way we count the builds by kind (top or bottom level, built,
//! updated, rehydrated from an offline build, copied), their inputs (the
//! instances or geometries, which geometries are opaque) and their flags,
//! and log the sums every 10 s. This is the first step of the
//! hardware ray-tracing port: what the title builds, how often, and how
//! much of it needs any-hit work.
//!
//! The builder's entry points are C++ methods (`this` first, the x64
//! convention, which `extern "system"` is) taking the D3D12 build
//! descriptions of the PC API, plus the console's batched form, whose
//! element is the description, a post-build count and pointer, and an
//! options stream (80 bytes).

#![cfg(windows)]

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::{HleExport, HleModule};

const DLL: &str = "xboxbvhbuilder.dll";

/// Whether the builder is watched (`VICTORY_BVH_LOG=1`).
pub fn serving() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("VICTORY_BVH_LOG").is_some_and(|v| v == "1")
            || victory_gpu::hwrt::on()
            || victory_gpu::hwcopy::on()
    })
}

const BUILD: &str = "?BuildRaytracingAccelerationStructure@XboxBvhBuilder@@QEAAXPEAUID3D12GraphicsCommandList4@@PEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC@@IPEBUD3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC@@@Z";
const BATCHED2: &str = "?BuildRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@QEAAXPEAUID3D12GraphicsCommandList6@@IPEBUD3D12XBOX_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_BATCHED_DESC2@@@Z";
const COPY: &str = "?CopyRaytracingAccelerationStructure@XboxBvhBuilder@@QEAAXPEAUID3D12GraphicsCommandList4@@_K1W4D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE@@@Z";
const REHYDRATE_BATCHED2: &str = "?RehydrateRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@QEAAJPEAUID3D12GraphicsCommandList8@@IPEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC@@PEB_K@Z";
const REHYDRATE_BATCHED: &str = "?RehydrateRaytracingAccelerationStructureBatchedX@XboxBvhBuilder@@QEAAJPEAUID3D12GraphicsCommandList8@@IPEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC@@@Z";

/// The title DLL's own export by its (mangled) name, found once.
fn original(name: &'static str) -> usize {
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
    static FOUND: std::sync::Mutex<Vec<(&'static str, usize)>> = std::sync::Mutex::new(Vec::new());
    let mut found = FOUND.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&(_, a)) = found.iter().find(|(n, _)| *n == name) {
        return a;
    }
    let c = std::ffi::CString::new(name).expect("no NUL");
    let module = builder_module();
    // SAFETY: a loaded module and a NUL-terminated name.
    let address = if module.is_null() {
        0
    } else {
        unsafe { GetProcAddress(module, c.as_ptr().cast()) }.map_or(0, |f| f as usize)
    };
    assert!(
        address != 0,
        "the title's XboxBvhBuilder.dll has no export {name}"
    );
    found.push((name, address));
    address
}

/// The title's builder DLL. The loader maps title DLLs under a name of its
/// own (`victory-image-<hash>.dll`), so it is the loaded module that exports
/// the builder's batched build.
fn builder_module() -> windows_sys::Win32::Foundation::HMODULE {
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
    use windows_sys::Win32::System::ProcessStatus::K32EnumProcessModules;
    static FOUND: OnceLock<usize> = OnceLock::new();
    *FOUND.get_or_init(|| {
        let key = std::ffi::CString::new(BATCHED2).expect("no NUL");
        let mut modules = vec![std::ptr::null_mut(); 1024];
        let mut needed = 0u32;
        // SAFETY: the current process (pseudo handle) and a buffer of the
        // size given.
        let ok = unsafe {
            K32EnumProcessModules(
                -1isize as _,
                modules.as_mut_ptr(),
                (modules.len() * size_of::<usize>()) as u32,
                &mut needed,
            )
        };
        if ok == 0 {
            return 0;
        }
        modules.truncate((needed as usize / size_of::<usize>()).min(modules.len()));
        modules
            .into_iter()
            // SAFETY: loaded modules and a NUL-terminated name.
            .find(|&m| unsafe { GetProcAddress(m, key.as_ptr().cast()) }.is_some())
            .map_or(0, |m| m as usize)
    }) as _
}

/// The sums since the last line.
#[derive(Default)]
struct Sums {
    calls: [AtomicU64; 5],
    top: AtomicU64,
    bottom: AtomicU64,
    updates: AtomicU64,
    instances: AtomicU64,
    geometries: AtomicU64,
    opaque: AtomicU64,
    triangles: AtomicU64,
    procedural: AtomicU64,
    /// Bits of the build flags seen (allow update 1, compaction 2, fast
    /// trace 4, fast build 8, minimize memory 0x10, perform update 0x20).
    flags: AtomicU64,
}

static SUMS: OnceLock<Sums> = OnceLock::new();
fn sums() -> &'static Sums {
    SUMS.get_or_init(Sums::default)
}

/// One D3D12 build description at `desc` (48 bytes): destination, inputs
/// (type, flags, count, layout, descriptions), source, scratch.
///
/// # Safety
/// `desc` points at a description the title passes.
unsafe fn count_desc(desc: *const u8) {
    let s = sums();
    // SAFETY: as the caller says; the fields are the PC API's.
    unsafe {
        let kind = desc.add(8).cast::<u32>().read_unaligned();
        let flags = desc.add(12).cast::<u32>().read_unaligned();
        let count = desc.add(16).cast::<u32>().read_unaligned();
        let layout = desc.add(20).cast::<u32>().read_unaligned();
        let list = desc.add(24).cast::<u64>().read_unaligned();
        s.flags.fetch_or(u64::from(flags), Relaxed);
        if flags & 0x20 != 0 {
            s.updates.fetch_add(1, Relaxed);
        }
        if kind == 0 {
            s.top.fetch_add(1, Relaxed);
            s.instances.fetch_add(u64::from(count), Relaxed);
            return;
        }
        s.bottom.fetch_add(1, Relaxed);
        s.geometries.fetch_add(u64::from(count), Relaxed);
        // Geometries: 56 bytes each (type, flags, then the triangle or box
        // description), in an array (layout 0) or by pointer (1).
        if list == 0 || count > 1 << 16 {
            return;
        }
        for i in 0..count as usize {
            let g = if layout == 0 {
                (list as *const u8).add(56 * i)
            } else {
                (list as *const *const u8).add(i).read_unaligned()
            };
            if g.is_null() {
                continue;
            }
            let (gkind, gflags) = (
                g.cast::<u32>().read_unaligned(),
                g.add(4).cast::<u32>().read_unaligned(),
            );
            if gflags & 1 != 0 {
                s.opaque.fetch_add(1, Relaxed);
            }
            if gkind == 0 {
                // Indexed: index count / 3, else vertex count / 3.
                let (index_format, index_count, vertex_count) = (
                    g.add(16).cast::<u32>().read_unaligned(),
                    g.add(24).cast::<u32>().read_unaligned(),
                    g.add(28).cast::<u32>().read_unaligned(),
                );
                let n = if index_format != 0 {
                    index_count
                } else {
                    vertex_count
                };
                s.triangles.fetch_add(u64::from(n / 3), Relaxed);
            } else {
                s.procedural.fetch_add(1, Relaxed);
            }
        }
    }
}

/// The line, every 10 s.
fn maybe_line() {
    use std::sync::Mutex;
    use std::time::Instant;
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    let Some(then) = *last else {
        *last = Some(now);
        return;
    };
    let secs = now.duration_since(then).as_secs_f64();
    if secs < 10.0 {
        return;
    }
    *last = Some(now);
    let s = sums();
    let take = |a: &AtomicU64| a.swap(0, Relaxed) as f64 / secs;
    let calls: Vec<String> = [
        "build",
        "batched",
        "copy",
        "rehydrate batched2",
        "rehydrate batched",
    ]
    .iter()
    .zip(&s.calls)
    .map(|(n, c)| format!("{n} {:.1}", take(c)))
    .collect();
    tracing::info!(
        "structure builds per second (VICTORY_BVH_LOG=1): calls {}; top level {:.1} with {:.0} instances; bottom level {:.1} with {:.0} geometries ({:.0} opaque, {:.0} triangles, {:.0} procedural); updates {:.1}; flags seen {:#x}",
        calls.join(", "),
        take(&s.top),
        take(&s.instances),
        take(&s.bottom),
        take(&s.geometries),
        take(&s.opaque),
        take(&s.triangles),
        take(&s.procedural),
        take(&s.updates),
        s.flags.swap(0, Relaxed),
    );
}

extern "system" fn build(
    this: *mut c_void,
    list: *mut c_void,
    desc: *const u8,
    posts: u32,
    post: *const c_void,
) {
    sums().calls[0].fetch_add(1, Relaxed);
    if !desc.is_null() {
        // SAFETY: the title's description.
        unsafe { count_desc(desc) };
    }
    maybe_line();
    let f: extern "system" fn(*mut c_void, *mut c_void, *const u8, u32, *const c_void) =
        // SAFETY: the title's export of this signature.
        unsafe { std::mem::transmute(original(BUILD)) };
    f(this, list, desc, posts, post);
    // SAFETY: our list and the title's description (48 bytes).
    unsafe { victory_gpu::hwcopy::after_builds(list, 1, desc, 48) };
}

extern "system" fn batched2(this: *mut c_void, list: *mut c_void, count: u32, descs: *const u8) {
    sums().calls[1].fetch_add(1, Relaxed);
    if !descs.is_null() {
        for i in 0..count as usize {
            // SAFETY: `count` elements of 80 bytes, the description first.
            unsafe { count_desc(descs.add(80 * i)) };
        }
    }
    maybe_line();
    // SAFETY: our list and the title's elements.
    unsafe { victory_gpu::hwrt::batched(list, count, descs) };
    let f: extern "system" fn(*mut c_void, *mut c_void, u32, *const u8) =
        // SAFETY: as above.
        unsafe { std::mem::transmute(original(BATCHED2)) };
    f(this, list, count, descs);
    // SAFETY: our list and the title's elements (80 bytes, the description first).
    unsafe { victory_gpu::hwcopy::after_builds(list, count, descs, 80) };
}

extern "system" fn copy(this: *mut c_void, list: *mut c_void, dest: u64, source: u64, mode: u32) {
    sums().calls[2].fetch_add(1, Relaxed);
    victory_gpu::hwrt::copied(dest, source);
    maybe_line();
    let f: extern "system" fn(*mut c_void, *mut c_void, u64, u64, u32) =
        // SAFETY: as above.
        unsafe { std::mem::transmute(original(COPY)) };
    f(this, list, dest, source, mode);
    // SAFETY: our list.
    unsafe { victory_gpu::hwcopy::after_copy(list, dest, source) };
}

extern "system" fn rehydrate_batched2(
    this: *mut c_void,
    list: *mut c_void,
    count: u32,
    descs: *const u8,
    sizes: *const u64,
) -> i32 {
    sums().calls[3].fetch_add(1, Relaxed);
    if !descs.is_null() {
        for i in 0..count as usize {
            // SAFETY: `count` descriptions of 48 bytes.
            unsafe { count_desc(descs.add(48 * i)) };
        }
    }
    maybe_line();
    let f: extern "system" fn(*mut c_void, *mut c_void, u32, *const u8, *const u64) -> i32 =
        // SAFETY: as above.
        unsafe { std::mem::transmute(original(REHYDRATE_BATCHED2)) };
    let r = f(this, list, count, descs, sizes);
    // SAFETY: our list and the title's descriptions (48 bytes).
    unsafe { victory_gpu::hwcopy::after_builds(list, count, descs, 48) };
    r
}

extern "system" fn rehydrate_batched(
    this: *mut c_void,
    list: *mut c_void,
    count: u32,
    descs: *const u8,
) -> i32 {
    sums().calls[4].fetch_add(1, Relaxed);
    if !descs.is_null() {
        for i in 0..count as usize {
            // SAFETY: as above.
            unsafe { count_desc(descs.add(48 * i)) };
        }
    }
    maybe_line();
    let f: extern "system" fn(*mut c_void, *mut c_void, u32, *const u8) -> i32 =
        // SAFETY: as above.
        unsafe { std::mem::transmute(original(REHYDRATE_BATCHED)) };
    let r = f(this, list, count, descs);
    // SAFETY: our list and the title's descriptions (48 bytes).
    unsafe { victory_gpu::hwcopy::after_builds(list, count, descs, 48) };
    r
}

/// The exports not counted: passed on as they are. None takes more than six
/// integer or pointer arguments, so six are passed on (the x64 caller
/// cleans up, and a callee reads only its own), and the return register
/// whatever it is (`this`, an HRESULT, nothing).
macro_rules! pass_on {
    ($($f:ident = $name:literal;)*) => {
        $(
            extern "system" fn $f(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> u64 {
                let g: extern "system" fn(u64, u64, u64, u64, u64, u64) -> u64 =
                    // SAFETY: the title's export; see the macro's comment.
                    unsafe { std::mem::transmute(original($name)) };
                g(a, b, c, d, e, f)
            }
        )*
        fn passed_on() -> Vec<(&'static str, usize)> { vec![$(($name, $f as *const () as usize)),*] }
    };
}

pass_on! {
    construct = "??0XboxBvhBuilder@@QEAA@PEAUID3D12Device11@@_N@Z";
    destruct = "??1XboxBvhBuilder@@QEAA@XZ";
    cpu_validate = "?CpuValidateResultX@XboxBvhBuilder@@QEAAXPEAUID3D12GraphicsCommandList4@@PEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC@@@Z";
    prebuild_info = "?GetRaytracingAccelerationStructurePrebuildInfo@XboxBvhBuilder@@QEAAXPEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS@@PEBUD3D12XBOX_XDXR_STREAM_DESC@@PEAUD3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO@@@Z";
    rehydrate_device = "?RehydrateRaytracingAccelerationStructureX@XboxBvhBuilder@@QEAAJPEAUID3D12Device11@@PEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC@@@Z";
    morton64 = "?Set64BitMortonCodes@XboxBvhBuilder@@QEAAX_N@Z";
    validate_rehydrate = "?ValidateRehydrateAccelerationStructureBuildDesc@XboxBvhBuilder@@QEAAJPEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC@@@Z";
}

pub(crate) fn module() -> HleModule {
    let mut exports = vec![
        HleExport {
            name: BUILD,
            address: build as *const () as usize,
        },
        HleExport {
            name: BATCHED2,
            address: batched2 as *const () as usize,
        },
        HleExport {
            name: COPY,
            address: copy as *const () as usize,
        },
        HleExport {
            name: REHYDRATE_BATCHED2,
            address: rehydrate_batched2 as *const () as usize,
        },
        HleExport {
            name: REHYDRATE_BATCHED,
            address: rehydrate_batched as *const () as usize,
        },
    ];
    exports.extend(
        passed_on()
            .into_iter()
            .map(|(name, address)| HleExport { name, address }),
    );
    HleModule {
        name: "bvh-builder",
        dlls: &[DLL],
        exports,
    }
}
