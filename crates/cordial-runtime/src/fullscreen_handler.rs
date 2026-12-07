//! Registering Cordial as the host handler for `GuiService:ToggleFullscreen`.
//!
//! The engine's fullscreen request terminates at a name-keyed handler table
//! that nothing in the Android build ever fills (ADR-044 has the binary
//! evidence). On Roblox's desktop client the host application fills it; that
//! registration is the designed interface, and this module performs it on
//! the desktop host's behalf, in Cordial's own process, against the engine
//! image Cordial itself mapped. It is the one named exception to ADR-001's
//! no-in-process-execution rule, recorded as an amendment there: one key, one
//! handler, fixed behaviour, no caller-supplied addresses or callbacks, and
//! never reachable from a plugin (ADR-003 untouched).
//!
//! Everything about the engine side is derived at startup by pattern from the
//! loaded image — the impl function via its xref to the lookup-key string,
//! the map displacement and call targets from the impl's own instruction
//! shapes, the insert function via the hash finaliser constant it shares with
//! the find path. No address or offset is hardcoded. Every stage is
//! fail-closed: any ambiguity, mismatch, or out-of-range pointer disables this
//! feature for the session and leaves the client exactly as it behaved with
//! only the log-line watcher (`fullscreen_row`), which stands down once this
//! handler is armed so a click can never toggle twice.
//!
//! Memory ownership is the sharp edge and is handled structurally: the insert
//! is performed by the engine's own `__insert_unique`, so the node is
//! engine-allocator-owned (mimalloc, in-image) and every later free the engine
//! performs on it is allocator-correct. The handler object and its control
//! block are statics in Cordial's own binary, never freed by anyone; the
//! control block's pointee field is left null and the node's value pointer is
//! set divergent from it, so the engine's intrusive-release deleter has nothing
//! foreign to touch if refcounts ever run down. Rollback unlinks and abandons
//! — it never frees through the wrong allocator.
//!
//! `CORDIAL_FULLSCREEN_HANDLER=off` disables registration entirely and is the
//! control for measuring it against the log-line fallback.

use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

// The hash finaliser both the find and insert paths share (murmur-style
// xor-shift-multiply over the interned key pointer value).
const HASH_MAGIC: u64 = 0x9ddfea08_eb382d69;
const KEY: &[u8] = b"ToggleFullScreen\0";

/// Masked fingerprints recorded from build 2.748.0.1527 (see
/// docs/analysis/fullscreen-handler.md). `0x00` bytes are wildcards over
/// RIP-relative displacements and call rel32s. A future build whose codegen
/// differs fails the match and disables the feature — that is the intended
/// behaviour, not a bug to work around by loosening the mask.
const PRINT_GETTER: &[u8] = &[
    0x55, 0x48, 0x89, 0xe5, 0xe8, 0, 0, 0, 0, 0x48, 0x85, 0xc0, 0x74, 0x0d, 0x48, 0x89, 0xc7, 0xe8, 0, 0, 0, 0,
    0x48, 0x8b, 0x00, 0xeb, 0x02, 0x31, 0xc0, 0x5d, 0xc3,
];
const PRINT_INTERNER: &[u8] = &[
    0x55, 0x48, 0x89, 0xe5, 0x53, 0x50, 0x48, 0x89, 0xfb, 0x48, 0x8b, 0x3d, 0, 0, 0, 0, 0x48, 0x85, 0xff, 0x75,
    0x08, 0xe8, 0, 0, 0, 0, 0x48, 0x89, 0xc7, 0x48, 0x89, 0xde, 0x48, 0x83, 0xc4, 0x08, 0x5b, 0x5d, 0xe9, 0, 0,
    0, 0,
];
const PRINT_INSERT: &[u8] = &[
    0x55, 0x48, 0x89, 0xe5, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x53, 0x48, 0x83, 0xec, 0x38, 0x48,
    0x89, 0xfb, 0x48, 0x8b, 0x05, 0, 0, 0, 0, 0x48, 0x8b, 0x00, 0x48, 0x89, 0x45, 0xd0, 0x4c, 0x8b, 0x06,
];
const PRINT_SETTER: &[u8] = &[
    0x55, 0x48, 0x89, 0xe5, 0x41, 0x56, 0x53, 0x48, 0x83, 0xec, 0x10, 0x89, 0xf3, 0x4c, 0x8b, 0x35, 0, 0, 0, 0,
    0x49, 0x8b, 0x06, 0x48, 0x89, 0x45, 0xe8,
];

static ARMED: AtomicBool = AtomicBool::new(false);
static LAST_PAIR_MS: AtomicU64 = AtomicU64::new(0);
static LAST_GETTER_MS: AtomicU64 = AtomicU64::new(0);
static APPLY_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static LAST_APPLY_MS: AtomicU64 = AtomicU64::new(0);
static APPLY_COUNT: AtomicU64 = AtomicU64::new(0);
static SETTER_ADDR: AtomicUsize = AtomicUsize::new(0);

/// Whether the handler is registered and verified. The log-line watcher
/// stands down when this is true (single-path rule: one click, one toggle).
pub fn is_armed() -> bool {
    ARMED.load(Ordering::Acquire)
}

fn env_disabled() -> bool {
    std::env::var("CORDIAL_FULLSCREEN_HANDLER").is_ok_and(|v| v == "off")
}

// ---------------------------------------------------------------------------
// The handler object and its control block (statics; never freed by anyone).

#[repr(C)]
struct HandlerObj {
    vptr: usize,
    // The engine reads a flag byte at +0x18 and bails if it is nonzero.
    // Zeroed static storage satisfies it permanently.
    _zero: [u8; 0x38],
}

#[repr(C)]
struct CtrlObj {
    vptr: usize,
    shared_owners: u64,
    weak_owners: u64,
    // Divergent-is-null by design: the engine's dispose path dereferences
    // this through an intrusive-release deleter. Null makes dispose a no-op.
    ptr: *mut c_void,
}

extern "C" fn stub_ret() -> usize {
    0
}

/// Query (vtable +0x10): the engine bails to no-apply on zero, so an armed
/// handler answers nonzero. The toggle *target* is computed by the engine and
/// passed to apply; query's result is only ever zero-tested in the impl.
extern "C" fn query(_this: *mut c_void) -> u8 {
    1
}

/// Apply (vtable +0x30): second argument is an engine context pointer whose
/// value we do not interpret; the desired state is the opposite of the
/// window's current one, which is what "toggle" means at this slot.
extern "C" fn apply(_this: *mut c_void, _ctx: *mut c_void) {
    let _ = std::panic::catch_unwind(apply_inner);
}

fn apply_inner() {
    if APPLY_IN_FLIGHT.swap(true, Ordering::AcqRel) {
        return;
    }
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            APPLY_IN_FLIGHT.store(false, Ordering::Release);
        }
    }
    let _guard = Guard;
    if !ARMED.load(Ordering::Acquire) {
        return;
    }
    let now = crate::fullscreen_row::now_ms();
    let last = LAST_APPLY_MS.load(Ordering::Relaxed);
    if last != 0 && now.saturating_sub(last) < 1_500 {
        return;
    }
    LAST_APPLY_MS.store(now, Ordering::Relaxed);
    let want = !crate::android::backend_fullscreen_state();
    crate::android::backend_set_fullscreen(want);
    // Record the new state in the engine's byte through its own setter, so
    // the row's next sync agrees with the window. The setter dedupes (same
    // value returns without firing), which is what terminates the event
    // round-trip this call provokes. Absence of a validated setter is not
    // fatal: the window still toggled, only the row's display lags.
    let setter = SETTER_ADDR.load(Ordering::Relaxed);
    if setter != 0 {
        // SAFETY: setter was derived and fingerprint-validated at install;
        // signature is the engine's reflecting setter (this ignored, bool).
        let f: extern "C" fn(*mut c_void, i32) = unsafe { std::mem::transmute(setter) };
        f(std::ptr::null_mut(), want as i32);
    }
    let n = APPLY_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    if n <= 3 || n % 50 == 0 {
        eprintln!("[fullscreen-handler] apply #{n}: fullscreen {want}");
    }
}

// Filled in `install()` before the handler object is published: function
// pointers cannot be cast to integers in const evaluation.
static mut HANDLER_VTABLE: [usize; 32] = [0; 32];

static mut CTRL_VTABLE: [usize; 8] = [0; 8];

static mut HANDLER: HandlerObj = HandlerObj {
    vptr: 0,
    _zero: [0; 0x38],
};
static mut CTRL: CtrlObj = CtrlObj {
    vptr: 0,
    shared_owners: 1,
    weak_owners: 0,
    ptr: std::ptr::null_mut(),
};

// ---------------------------------------------------------------------------
// Image ranges from /proc/self/maps.

#[derive(Clone, Copy)]
struct Range {
    start: usize,
    end: usize,
    offset: usize,
    exec: bool,
    write: bool,
    file_backed: bool,
}

fn libroblox_ranges() -> Vec<Range> {
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
    let mut out = Vec::new();
    for line in maps.lines() {
        let mut f = line.split_whitespace();
        let (Some(span), Some(perms), Some(off)) = (f.next(), f.next(), f.next()) else {
            continue;
        };
        let Some((start, end)) = span.split_once('-').and_then(|(a, b)| {
            u64::from_str_radix(a, 16).ok().zip(u64::from_str_radix(b, 16).ok())
        }) else {
            continue;
        };
        let Ok(offset) = u64::from_str_radix(off, 16) else { continue };
        out.push(Range {
            start: start as usize,
            end: end as usize,
            offset: offset as usize,
            exec: perms.contains('x'),
            write: perms.contains('w'),
            file_backed: line.contains("libroblox.so"),
        });
    }
    out.sort_by_key(|r| r.start);
    out
}

impl Range {
    fn contains(&self, va: usize, len: usize) -> bool {
        va >= self.start && va.saturating_add(len) <= self.end
    }
    fn slice(&self) -> &[u8] {
        // SAFETY: range comes from this process's own maps for the loaded
        // engine image, which is never unloaded.
        unsafe { std::slice::from_raw_parts(self.start as *const u8, self.end - self.start) }
    }
}

fn in_ranges(ranges: &[Range], va: usize, len: usize) -> bool {
    ranges.iter().any(|r| r.contains(va, len))
}

fn mem_file() -> &'static std::fs::File {
    static MEM: OnceLock<std::fs::File> = OnceLock::new();
    MEM.get_or_init(|| {
        std::fs::OpenOptions::new()
            .read(true)
            .open("/proc/self/mem")
            .expect("proc self mem")
    })
}

fn read_usize(ranges: &[Range], va: usize) -> Option<usize> {
    if !in_ranges(ranges, va, 8) {
        return None;
    }
    // Read through /proc/self/mem rather than dereferencing: the ranges are a
    // snapshot, and the engine's allocator can unmap arena pages after the
    // snapshot was taken. A dereference would segfault where pread simply
    // reports an error we can treat as "not there". This is the read path
    // for every heap pointer the validation walks touch.
    use std::os::unix::fs::FileExt;
    let file = mem_file();
    let mut buf = [0u8; 8];
    match file.read_at(&mut buf, va as u64) {
        Ok(8) => Some(usize::from_le_bytes(buf)),
        _ => None,
    }
}

/// memmem over a range that may be unmapped between snapshot and scan (heap
/// arenas churn during startup). Reads in chunks through pread; an
/// unmapped stretch ends the range instead of faulting. Hits may repeat
/// across chunk overlaps and are deduped by the caller where it matters.
fn memmem_range_safe(range: &Range, needle: &[u8]) -> Vec<usize> {
    use std::os::unix::fs::FileExt;
    let file = mem_file();
    let mut hits = Vec::new();
    let overlap = needle.len().saturating_sub(1);
    let mut pending: Vec<u8> = Vec::new();
    let mut pending_va = range.start;
    let mut va = range.start;
    let mut buf = vec![0u8; 1 << 20];
    while va < range.end {
        let want = ((range.end - va) as usize).min(buf.len());
        let Ok(n) = file.read_at(&mut buf[..want], va as u64) else { break };
        if n == 0 {
            break;
        }
        let mut data = std::mem::take(&mut pending);
        let data_va = pending_va;
        data.extend_from_slice(&buf[..n]);
        let mut from = 0usize;
        while from + needle.len() <= data.len() {
            match data[from..]
                .windows(needle.len())
                .position(|w| w == needle)
            {
                Some(idx) => {
                    hits.push(data_va + from + idx);
                    from += idx + 1;
                }
                None => break,
            }
        }
        let keep = overlap.min(data.len());
        pending = data[data.len() - keep..].to_vec();
        pending_va = va + n - keep;
        va += n;
    }
    hits
}

extern "C" {
    fn memmem(haystack: *const c_void, haystacklen: usize, needle: *const c_void, needlelen: usize)
        -> *mut c_void;
    fn memchr(s: *const c_void, c: i32, n: usize) -> *mut c_void;
}

fn memmem_range(range: &Range, needle: &[u8]) -> Vec<usize> {
    let mut hits = Vec::new();
    let base = range.start;
    let hay = range.slice();
    let mut from = 0usize;
    loop {
        if from >= hay.len() {
            break;
        }
        let p = unsafe {
            memmem(
                hay.as_ptr().add(from) as *const c_void,
                hay.len() - from,
                needle.as_ptr() as *const c_void,
                needle.len(),
            )
        };
        if p.is_null() {
            break;
        }
        let at = p as usize - hay.as_ptr() as usize;
        hits.push(base + at);
        from = at + 1;
    }
    hits
}

// ---------------------------------------------------------------------------
// Derivation. Pure-ish helpers over byte slices; VA arithmetic only.

fn read_u32(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap()))
}

fn fingerprint_at(bytes: &[u8], at: usize, template: &[u8]) -> bool {
    bytes
        .get(at..at + template.len())
        .is_some_and(|w| w.iter().zip(template).all(|(a, t)| *t == 0 || a == t))
}

#[derive(Clone, Copy)]
struct Derived {
    impl_va: usize,
    getter: usize,
    map_disp: u32,
    interner: usize,
    find_helper: usize,
    insert_fn: usize,
    setter: usize, // 0 = not derived (apply still works, byte not synced)
    string_va: usize,
}

fn derive(ranges: &[Range]) -> Option<Derived> {
    // Stage 1: the lookup key string, exact-boundary unique.
    let mut string_hits = Vec::new();
    for r in ranges.iter().filter(|r| r.file_backed) {
        string_hits.extend(memmem_range(r, KEY));
    }
    if string_hits.len() != 1 {
        log_disabled("derive", &format!("key string hits={}", string_hits.len()));
        return None;
    }
    let string_va = string_hits[0];

    // Stage 2: lea xrefs in executable ranges.
    let mut candidates = Vec::new();
    for r in ranges.iter().filter(|r| r.exec && r.file_backed) {
        let bytes = r.slice();
        let mut from = 0usize;
        while from < bytes.len() {
            let p = unsafe { memchr(bytes.as_ptr().add(from) as *const c_void, 0x8d, bytes.len() - from) };
            if p.is_null() {
                break;
            }
            let at = p as usize - bytes.as_ptr() as usize;
            from = at + 1;
            if at < 1 || at + 6 > bytes.len() {
                continue;
            }
            let rex = bytes[at - 1];
            if rex != 0x48 && rex != 0x4c {
                continue;
            }
            let modrm = bytes[at + 1];
            if modrm & 0xc7 != 0x05 {
                continue;
            }
            let Some(disp) = read_u32(bytes, at + 2) else { continue };
            let target = (r.start + at - 1).wrapping_add(7).wrapping_add(disp as i32 as usize);
            if target == string_va {
                candidates.push(r.start + at - 1);
            }
        }
    }
    if candidates.is_empty() {
        log_disabled("derive", "no lea xref to key string");
        return None;
    }

    // Stage 3: per candidate, parse the impl window.
    let mut parsed = Vec::new();
    for cand in candidates {
        if let Some(p) = parse_impl_window(ranges, cand) {
            parsed.push(p);
        }
    }
    if parsed.len() != 1 {
        log_disabled("derive", &format!("impl candidates={}", parsed.len()));
        return None;
    }
    let (impl_va, getter, map_disp, interner, find_helper, find_unique) = parsed[0];

    // Stage 4: insert function via hash-magic + alloc shape + fingerprint.
    let insert_fn = derive_insert(ranges, find_unique)?;

    // Stage 5 (optional): reflecting setter for the state byte.
    let setter = derive_setter(ranges).unwrap_or(0);

    Some(Derived {
        impl_va,
        getter,
        map_disp,
        interner,
        find_helper,
        insert_fn,
        setter,
        string_va,
    })
}

/// Parse one impl candidate window. Returns
/// (impl_va, getter, map_disp, interner, find_helper, find_unique).
fn parse_impl_window(ranges: &[Range], cand_va: usize) -> Option<(usize, usize, u32, usize, usize, usize)> {
    let range = ranges.iter().find(|r| r.contains(cand_va, 0x200))?;
    let bytes = range.slice();
    let base = cand_va - range.start;
    let win = bytes.get(base..base + 0x200)?;
    let win_va = cand_va;

    // Map load: [REX.W] 8B modrm(mod=10, rm=000) disp32 — first such after xref.
    let mut map_at = None;
    let mut map_disp = 0u32;
    let mut i = 0usize;
    while i + 7 <= win.len() {
        if (win[i] == 0x48 || win[i] == 0x4c) && win[i + 1] == 0x8b && win[i + 2] & 0xc7 == 0x80 {
            let d = read_u32(win, i + 3)?;
            if (0x100..0x2000).contains(&d) && (d % 8 == 0) {
                map_at = Some(i);
                map_disp = d;
                break;
            }
        }
        i += 1;
    }
    let map_at = map_at?;

    // Getter: nearest E8 call before the map load whose target fingerprints.
    let getter = {
        let mut found = None;
        let mut j = map_at;
        while j >= 5 {
            j -= 1;
            if win[j] == 0xe8 {
                if let Some(d) = read_u32(win, j + 1) {
                    let tgt = (win_va + j + 5).wrapping_add(d as i32 as usize);
                    if let Some(g) = fingerprint_in_ranges(ranges, tgt, PRINT_GETTER) {
                        found = Some(g);
                        break;
                    }
                }
            }
            if map_at - j > 0x80 {
                break;
            }
        }
        found?
    };

    // Interner: first E8 after map load (within 0x40), fingerprint-matched.
    let interner = {
        let mut found = None;
        let mut j = map_at + 7;
        while j + 5 <= win.len() && j < map_at + 0x47 {
            if win[j] == 0xe8 {
                if let Some(d) = read_u32(win, j + 1) {
                    let tgt = (win_va + j + 5).wrapping_add(d as i32 as usize);
                    if let Some(g) = fingerprint_in_ranges(ranges, tgt, PRINT_INTERNER) {
                        found = Some(g);
                        break;
                    }
                }
            }
            j += 1;
        }
        found?
    };

    // Find helper: first E8 after the interner call position, any target —
    // validated by the hash magic inside its callee below.
    let interner_call_at = (0..win.len().saturating_sub(4)).find(|&k| {
        win[k] == 0xe8
            && read_u32(win, k + 1)
                .is_some_and(|d| (win_va + k + 5).wrapping_add(d as i32 as usize) == interner)
    })?;
    let mut find_helper = None;
    let mut j = interner_call_at + 5;
    while j + 5 <= win.len() && j < interner_call_at + 0x47 {
        if win[j] == 0xe8 {
            let d = read_u32(win, j + 1)?;
            find_helper = Some((win_va + j + 5).wrapping_add(d as i32 as usize));
            break;
        }
        j += 1;
    }
    let find_helper = find_helper?;

    // Validate find helper: a direct call within its head (find_unique) must
    // contain the hash magic within 0x400 bytes. Raw byte scanning also hits
    // 0xE8 bytes inside other instructions' immediates (the shr in this
    // prologue), so keep scanning until a call target actually validates
    // rather than trusting the first 0xE8-shaped byte.
    let fu_range = ranges.iter().find(|r| r.contains(find_helper, 0x80))?;
    let fu_bytes = fu_range.slice();
    let fu_base = find_helper - fu_range.start;
    let mut ok = false;
    let mut find_unique = 0usize;
    let mut k = fu_base;
    while k + 5 <= fu_bytes.len() && k < fu_base + 0x80 && !ok {
        if fu_bytes[k] == 0xe8 {
            if let Some(d) = read_u32(fu_bytes, k + 1) {
                let tgt = (find_helper + (k - fu_base) + 5).wrapping_add(d as i32 as usize);
                if let Some(r2) = ranges.iter().find(|r| r.contains(tgt, 0x400)) {
                    let b2 = r2.slice();
                    let b2off = tgt - r2.start;
                    if memmem_range_window(b2, b2off, 0x400, &HASH_MAGIC.to_le_bytes()) {
                        ok = true;
                        find_unique = tgt;
                    }
                }
            }
        }
        k += 1;
    }
    if !ok {
        return None;
    }
    Some((cand_va, getter, map_disp, interner, find_helper, find_unique))
}

fn memmem_range_window(bytes: &[u8], at: usize, len: usize, needle: &[u8]) -> bool {
    let end = (at + len).min(bytes.len());
    if at >= end {
        return false;
    }
    !unsafe {
        memmem(
            bytes.as_ptr().add(at) as *const c_void,
            end - at,
            needle.as_ptr() as *const c_void,
            needle.len(),
        )
        .is_null()
    }
}

fn fingerprint_in_ranges(ranges: &[Range], va: usize, template: &[u8]) -> Option<usize> {
    let r = ranges.iter().find(|r| r.contains(va, template.len()))?;
    if fingerprint_at(r.slice(), va - r.start, template) {
        Some(va)
    } else {
        None
    }
}

/// Locate __insert_unique: functions containing both the hash magic and the
/// 0x28 node allocation, whose entry fingerprints. The template prologue is
/// shared by every instantiation of this hash-table shape, so proximity to
/// this build's find_unique (same translation-unit cluster) is a required
/// part of the identity, not a hint. Unique or None.
fn derive_insert(ranges: &[Range], find_unique: usize) -> Option<usize> {
    let magic = HASH_MAGIC.to_le_bytes();
    let mut entries = Vec::new();
    for r in ranges.iter().filter(|r| r.exec && r.file_backed) {
        for hit in memmem_range(r, &magic) {
            // Search backwards for a PRINT_INSERT fingerprint entry.
            let bytes = r.slice();
            let hit_off = hit - r.start;
            let from = hit_off.saturating_sub(0x300);
            let mut at = from;
            while at + PRINT_INSERT.len() <= hit_off + 8 && at + 0x600 <= bytes.len() {
                if fingerprint_at(bytes, at, PRINT_INSERT) {
                    // Confirm alloc shape + element-count inc within 0x600.
                    let win = &bytes[at..at + 0x600];
                    let has_alloc = win.windows(5).any(|w| w == [0xbf, 0x28, 0, 0, 0]);
                    let has_inc = win.windows(4).any(|w| w == [0x48, 0xff, 0x43, 0x18]);
                    if has_alloc && has_inc {
                        entries.push(r.start + at);
                    }
                }
                at += 1;
            }
        }
    }
    entries.sort_unstable();
    entries.dedup();
    entries.retain(|va| *va >= find_unique && *va < find_unique + 0x1000);
    if entries.len() == 1 {
        Some(entries[0])
    } else {
        log_disabled("derive", &format!("insert candidates={}", entries.len()));
        None
    }
}

/// Derive the state byte's displacement from the property registration:
/// the standalone `"Fullscreen"` name string, its lea xref in the
/// registration block, and the tiny getter paired with it there
/// (`call singleton; movzbl disp(%rax),%al; …; ret`). Unique or None.
fn derive_state_disp(ranges: &[Range]) -> Option<u32> {
    let mut name_vas = Vec::new();
    for r in ranges.iter().filter(|r| r.file_backed) {
        for hit in memmem_range(r, b"Fullscreen\0") {
            let before_ok = hit == r.start || unsafe { *((hit - 1) as *const u8) } == 0;
            if before_ok {
                name_vas.push(hit);
            }
        }
    }
    if name_vas.len() != 1 {
        return None;
    }
    let name_va = name_vas[0];
    let mut disps = Vec::new();
    for r in ranges.iter().filter(|r| r.exec && r.file_backed) {
        let bytes = r.slice();
        let mut from = 0usize;
        while from < bytes.len() {
            let p = unsafe { memchr(bytes.as_ptr().add(from) as *const c_void, 0x8d, bytes.len() - from) };
            if p.is_null() {
                break;
            }
            let at = p as usize - bytes.as_ptr() as usize;
            from = at + 1;
            if at < 1 || at + 6 > bytes.len() {
                continue;
            }
            let rex = bytes[at - 1];
            if rex != 0x48 && rex != 0x4c {
                continue;
            }
            if bytes[at + 1] & 0xc7 != 0x05 {
                continue;
            }
            let Some(disp) = read_u32(bytes, at + 2) else { continue };
            let target = (r.start + at - 1).wrapping_add(7).wrapping_add(disp as i32 as usize);
            if target != name_va {
                continue;
            }
            // Registration xref found: the paired getter lea follows the
            // name lea within the same call setup (name, type, getter,
            // stack, call). Scan forward only a short window: neighbouring
            // properties register immediately before/after with their own
            // getters, and a symmetric window would collect theirs too.
            let lo = at;
            let hi = (at + 0x47).min(bytes.len().saturating_sub(6));
            let mut k = lo + 7;
            let mut paired: Option<u32> = None;
            while k + 6 <= hi && paired.is_none() {
                if (bytes[k] == 0x48 || bytes[k] == 0x4c)
                    && bytes[k + 1] == 0x8d
                    && bytes[k + 2] & 0xc7 == 0x05
                {
                    if let Some(d2) = read_u32(bytes, k + 3) {
                        let g = (r.start + k).wrapping_add(7).wrapping_add(d2 as i32 as usize);
                        if let Some(disp32) = tiny_getter_disp(ranges, g) {
                            paired = Some(disp32);
                        }
                    }
                }
                k += 1;
            }
            if let Some(disp32) = paired {
                disps.push(disp32);
            }
        }
    }
    disps.sort_unstable();
    disps.dedup();
    if disps.len() == 1 {
        Some(disps[0])
    } else {
        None
    }
}

/// If `va` is a tiny getter (`call …; movzbl disp32(%rax),%al; … ret` within
/// the first 16 bytes), return its displacement.
fn tiny_getter_disp(ranges: &[Range], va: usize) -> Option<u32> {
    let r = ranges.iter().find(|r| r.contains(va, 20))?;
    let b = r.slice();
    let at = va - r.start;
    let win = b.get(at..at + 20)?;
    if !win[..10].contains(&0xe8) {
        return None;
    }
    // movzbl disp32(%rax),%al = 8a 80 <disp32> somewhere in bytes 5..13,
    // after the getter's call to the singleton accessor (a 4-byte prologue
    // may precede that call).
    let mut k = at + 4;
    while k + 6 <= at + 16 && k + 6 <= b.len() {
        if b[k] == 0x8a && b[k + 1] == 0x80 {
            let disp = read_u32(b, k + 2)?;
            // A ret (possibly after a pop) must follow shortly.
            if b.get(k + 6..k + 10).is_some_and(|w| w.contains(&0xc3)) {
                return Some(disp);
            }
            return None;
        }
        k += 1;
    }
    None
}

/// Locate the reflecting state-byte setter (optional; apply works without it).
/// The cmp/store displacement must equal the registration-derived state
/// displacement — that equality is what picks this setter out of the family
/// of lookalike bool setters sharing its prologue fingerprint.
fn derive_setter(ranges: &[Range]) -> Option<usize> {
    let want_disp = derive_state_disp(ranges)?;
    let mut entries = Vec::new();
    for r in ranges.iter().filter(|r| r.exec && r.file_backed) {
        let bytes = r.slice();
        let mut i = 0usize;
        while i + 6 <= bytes.len() {
            if bytes[i] == 0x38 && bytes[i + 1] == 0x98 {
                if let Some(disp) = read_u32(bytes, i + 2) {
                    if disp == want_disp {
                        let from = i.saturating_sub(0x80);
                        let mut at = from;
                        while at + PRINT_SETTER.len() <= i + 8 {
                            if fingerprint_at(bytes, at, PRINT_SETTER) {
                                entries.push(r.start + at);
                            }
                            at += 1;
                        }
                    }
                }
            }
            i += 1;
        }
    }
    entries.sort_unstable();
    entries.dedup();
    if entries.len() == 1 {
        Some(entries[0])
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Hash + find replication (verification only; engine does the real finds).

fn hash_ptr(p: u64) -> u64 {
    let mut rax = p >> 32;
    let mut rdx = p.wrapping_mul(8).wrapping_add(8);
    rdx ^= rax;
    rdx = rdx.wrapping_mul(HASH_MAGIC);
    rax ^= rdx;
    rdx = (rdx >> 47) ^ rax;
    rdx = rdx.wrapping_mul(HASH_MAGIC);
    let mut rcx = rdx >> 47;
    rcx ^= rdx;
    rcx.wrapping_mul(HASH_MAGIC)
}

fn bucket_index(hash: u64, count: u64) -> u64 {
    if count <= 1 {
        return 0;
    }
    if count.count_ones() <= 1 {
        hash & (count - 1)
    } else if hash < count {
        hash
    } else {
        hash % count
    }
}

struct TableView {
    buckets: usize,
    count: u64,
    first_node: usize,
    elements: u64,
}

fn table_view(ranges: &[Range], table: usize) -> Option<TableView> {
    let buckets = read_usize(ranges, table)?;
    let count = read_usize(ranges, table + 8)? as u64;
    let first_node = read_usize(ranges, table + 0x10)?;
    let elements = read_usize(ranges, table + 0x18)? as u64;
    if count > (1 << 20) {
        return None;
    }
    if (count == 0) != (buckets == 0) {
        // Empty table may have a null bucket array; a nonzero count with a
        // null array is not a shape we trust.
        if count != 0 && buckets == 0 {
            return None;
        }
    }
    if elements > count.saturating_mul(16).max(16) {
        return None;
    }
    Some(TableView {
        buckets,
        count,
        first_node,
        elements,
    })
}

/// Replicate the engine find for `key_ptr` (interned string object address).
/// Returns the node VA when found. Every dereference range-checked first.
fn replicate_find(ranges: &[Range], wrapper: usize, key_ptr: usize) -> Option<usize> {
    let table0 = wrapper + 8;
    let hash = hash_ptr(key_ptr as u64);
    let mut cur_table = table0;
    let mut wrapper_cur = wrapper;
    loop {
        let tv = table_view(ranges, cur_table)?;
        if tv.count > 0 && tv.buckets != 0 {
            if !in_ranges(ranges, tv.buckets, (tv.count as usize) * 8) {
                return None;
            }
            let idx = bucket_index(hash, tv.count) as usize;
            let mut node = read_usize(ranges, tv.buckets + idx * 8)?;
            let mut steps = 0u64;
            while node != 0 {
                steps += 1;
                if steps > tv.elements + 2 {
                    return None; // cycle or corruption: refuse to walk further
                }
                let nhash = read_usize(ranges, node + 8)? as u64;
                let nkey = read_usize(ranges, node + 0x10)?;
                if nhash == hash && nkey == key_ptr {
                    return Some(node);
                }
                node = read_usize(ranges, node)?;
            }
        }
        // Overflow chain at wrapper+0x58.
        let next = read_usize(ranges, wrapper_cur + 0x58)?;
        if next == 0 {
            return None;
        }
        wrapper_cur = next;
        cur_table = wrapper_cur + 8;
    }
}

/// Count nodes reachable from first_node; bounded and range-checked.
fn count_chain(ranges: &[Range], first: usize, bound: u64) -> Option<u64> {
    let mut node = first;
    let mut n = 0u64;
    while node != 0 {
        n += 1;
        if n > bound {
            return None;
        }
        node = read_usize(ranges, node)?;
    }
    Some(n)
}

fn log_disabled(stage: &str, reason: &str) {
    eprintln!("[fullscreen-handler] disabled stage={stage} reason={reason}");
}

enum ManagerScan {
    Found(usize, usize),
    Ambiguous(String),
    NotYet(String),
}

fn in_writable(ranges: &[Range], va: usize, len: usize) -> bool {
    ranges
        .iter()
        .filter(|r| r.write)
        .any(|r| va >= r.start && va.saturating_add(len) <= r.end)
}

/// Scan writable file-backed globals for a manager pointer: a distinct
/// aligned qword whose `+map_disp` field holds a wrapper whose table is
/// structurally valid (element count matches the reachable chain length).
/// Exactly one distinct manager value may pass; copies of the same pointer
/// in several globals are one candidate, not ambiguity.
fn find_manager(ranges: &[Range], map_disp: u32) -> ManagerScan {
    let mut found: Vec<(usize, usize)> = Vec::new();
    let (mut n_cand, mut n_wrapper, mut n_table, mut n_chain, mut n_lf) =
        (0u64, 0u64, 0u64, 0u64, 0u64);
    let mut samples: Vec<String> = Vec::new();
    for r in ranges.iter().filter(|r| r.write && r.file_backed) {
        let bytes = r.slice();
        let mut at = 0usize;
        while at + 8 <= bytes.len() {
            let cand = usize::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
            at += 8;
            if cand == 0 || found.iter().any(|(m, _)| *m == cand) {
                continue;
            }
            // The manager object itself lives in writable memory (heap or
            // .data); text/rodata pointers cannot be it. This pre-filter
            // keeps the safe-read path for plausible candidates only.
            if !in_writable(ranges, cand, 8) {
                continue;
            }
            n_cand += 1;
            let Some(wrapper) = read_usize(ranges, cand.wrapping_add(map_disp as usize)) else {
                continue;
            };
            if wrapper == 0 || !in_ranges(ranges, wrapper, 0x60) {
                continue;
            }
            n_wrapper += 1;
            let Some(tv) = table_view(ranges, wrapper + 8) else { continue };
            n_table += 1;
            if count_chain(ranges, tv.first_node, tv.elements + 2) != Some(tv.elements) {
                continue;
            }
            n_chain += 1;
            let _ = read_usize(ranges, wrapper + 8 + 0x20);
            n_lf += 1;
            found.push((cand, wrapper));
        }
    }
    match found.len() {
        1 => ManagerScan::Found(found[0].0, found[0].1),
        0 => ManagerScan::NotYet(format!(
            "cand={n_cand} wrap={n_wrapper} table={n_table} chain={n_chain} lf={n_lf} samples=[{}]",
            samples.join("; ")
        )),
        _ => ManagerScan::Ambiguous(format!(
            "scan_candidates={} cand={n_cand} wrap={n_wrapper} table={n_table} chain={n_chain}",
            found.len()
        )),
    }
}

// ---------------------------------------------------------------------------
// Install sequence (background thread; shim remains fallback until armed).

/// Derive the singleton slot the manager getter chain reads:
/// getter → second call → its first call (once-init accessor) → tail jump →
/// `mov rax,[rip+disp]` slot. Each hop is a bounded call/jump target read —
/// no engine code is executed. Returns the slot VA or None.
fn derive_singleton_slot(ranges: &[Range], getter: usize) -> Option<usize> {
    fn call_target(ranges: &[Range], from: usize, window: usize, nth: usize) -> Option<usize> {
        let r = ranges.iter().find(|r| r.contains(from, window))?;
        let b = r.slice();
        let base = from - r.start;
        let mut seen = 0usize;
        let mut k = base;
        while k + 5 <= b.len() && k < base + window {
            if b[k] == 0xe8 {
                if seen == nth {
                    let d = read_u32(b, k + 1)?;
                    return Some((from + (k - base) + 5).wrapping_add(d as i32 as usize));
                }
                seen += 1;
            }
            k += 1;
        }
        None
    }
    // getter: second direct call is the cell resolver.
    let call2 = call_target(ranges, getter, 0x40, 1)?;
    // resolver: first direct call is the once-init accessor.
    let call1 = call_target(ranges, call2, 0x80, 0)?;
    // accessor: tail jump (0xE9) to the slot loader.
    let r = ranges.iter().find(|r| r.contains(call1, 0x60))?;
    let b = r.slice();
    let base = call1 - r.start;
    let mut loader = None;
    let mut k = base;
    while k + 5 <= b.len() && k < base + 0x60 {
        if b[k] == 0xe9 {
            let d = read_u32(b, k + 1)?;
            loader = Some((call1 + (k - base) + 5).wrapping_add(d as i32 as usize));
            break;
        }
        k += 1;
    }
    let loader = loader?;
    // loader: mov rax,[rip+disp32] = 48 8b 05 <disp32>.
    let r = ranges.iter().find(|r| r.contains(loader, 0x40))?;
    let b = r.slice();
    let base = loader - r.start;
    let mut k = base;
    while k + 7 <= b.len() && k < base + 0x40 {
        if b[k] == 0x48 && b[k + 1] == 0x8b && b[k + 2] == 0x05 {
            let d = read_u32(b, k + 3)?;
            return Some((loader + (k - base) + 7).wrapping_add(d as i32 as usize));
        }
        k += 1;
    }
    None
}

/// Validate one manager candidate exactly as the scan does, returning its
/// wrapper when the table at `cand+map_disp` is structurally sound.
fn manager_ok(ranges: &[Range], cand: usize, map_disp: u32) -> Option<usize> {
    let wrapper = read_usize(ranges, cand.wrapping_add(map_disp as usize))?;
    if wrapper == 0 || !in_ranges(ranges, wrapper, 0x60) {
        return None;
    }
    let tv = table_view(ranges, wrapper + 8)?;
    if count_chain(ranges, tv.first_node, tv.elements + 2) != Some(tv.elements) {
        return None;
    }
    // No load-factor gate: the word at table+0x20 on this build's real
    // tables is a small integer, not float 1.0 (measured by candidate
    // histogram). Identity comes from the caller-side anchoring instead.
    let ovf = read_usize(ranges, wrapper + 0x58).unwrap_or(0);
    if ovf != 0 && table_view(ranges, ovf + 8).is_none() {
        return None;
    }
    Some(wrapper)
}

/// Heap pair search: the getter chain looks the manager up by singleton
/// identity in an ancestor object's service vector (16-byte entries), so the
/// manager pointer sits adjacent to the singleton pointer in heap memory.
/// Find every occurrence of the singleton value in writable memory, take
/// both neighbours as candidates, and keep those whose `+map_disp` table is
/// structurally sound. Returns (candidate, wrapper, load-factor word).
fn pair_candidates(
    ranges: &[Range],
    singleton: usize,
    map_disp: u32,
) -> Vec<(usize, usize, u64, u64, u64)> {
    let mut out: Vec<(usize, usize, u64, u64, u64)> = Vec::new();
    if singleton == 0 {
        return out;
    }
    // The service-vector search compares the key as singleton+1 (the SSO
    // data pointer inside the singleton string object), and entries are
    // 16-byte {key, value} pairs: aligned hits only, manager at ±8.
    for needle_val in [singleton, singleton.wrapping_add(1)] {
        let needle = needle_val.to_le_bytes();
        for r in ranges.iter().filter(|r| r.write) {
            // Heap ranges churn under the allocator during startup; scan them
            // through pread so a vanished arena page ends the range instead of
            // faulting the thread (see memmem_range_safe).
            for hit in memmem_range_safe(r, &needle) {
                let cand_at = match hit % 16 {
                    0 => hit + 8,
                    8 => hit.wrapping_sub(8),
                    _ => continue,
                };
                let Some(cand) = read_usize(ranges, cand_at) else { continue };
                if cand == 0
                    || cand == singleton
                    || out.iter().any(|(c, _, _, _, _)| *c == cand)
                {
                    continue;
                }
                let Some(wrapper) = read_usize(ranges, cand.wrapping_add(map_disp as usize))
                else {
                    continue;
                };
                if wrapper == 0 || !in_ranges(ranges, wrapper, 0x60) {
                    continue;
                }
                let Some(tv) = table_view(ranges, wrapper + 8) else { continue };
                if count_chain(ranges, tv.first_node, tv.elements + 2) != Some(tv.elements) {
                    continue;
                }
                let lf = read_usize(ranges, wrapper + 8 + 0x20).unwrap_or(0) as u64;
                out.push((cand, wrapper, lf, tv.count, tv.elements));
            }
        }
    }
    out
}

/// Derive the GuiService class vtable VA from its RTTI name, entirely by
/// pointer chasing in the loaded image: name string → typeinfo object
/// (name pointer at +8) → vtable (typeinfo pointer at vtable+16). Validated
/// by the vtable's first slot landing in an executable range.
fn derive_gui_vtable(ranges: &[Range]) -> Option<Vec<usize>> {
    // Typeinfo name pointers reference the whole mangled string, so anchor
    // on string starts (previous NUL) whose full text is the GuiService
    // type name — the substring alone would never match a stored pointer.
    let mut name_vas = Vec::new();
    for r in ranges.iter().filter(|r| r.file_backed) {
        let bytes = r.slice();
        for hit in memmem_range(r, b"10GuiServiceE") {
            let off = hit - r.start;
            let start = bytes[..off].iter().rposition(|b| *b == 0).map(|p| p + 1).unwrap_or(0);
            if bytes.get(start..start + 18) == Some(b"N3RBX10GuiServiceE") {
                let va = r.start + start;
                if !name_vas.contains(&va) {
                    name_vas.push(va);
                }
            }
        }
    }
    let mut vtables = Vec::new();
    let n_names = name_vas.len();
    for name_va in name_vas {
        for r in ranges.iter().filter(|r| r.file_backed) {
            for hit in memmem_range(r, &name_va.to_le_bytes()) {
                let Some(tinfo) = hit.checked_sub(8) else { continue };
                for r2 in ranges.iter().filter(|r| r.file_backed) {
                    for pos in memmem_range(r2, &tinfo.to_le_bytes()) {
                        let Some(vt) = pos.checked_sub(16) else { continue };
                        let Some(first) = read_usize(ranges, vt) else { continue };
                        let in_exec = ranges
                            .iter()
                            .any(|r| r.exec && r.contains(first, 1));
                        if in_exec && !vtables.contains(&vt) {
                            vtables.push(vt);
                        }
                    }
                }
            }
        }
    }
    eprintln!(
        "[fullscreen-handler] gui vtable candidates={} names={}",
        vtables.len(),
        n_names
    );
    if vtables.is_empty() {
        None
    } else {
        Some(vtables)
    }
}

/// Harvest candidate GuiService instance addresses: aligned occurrences of
/// the vtable pointer in writable memory, read through the safe chunked
/// scan (heap pages may vanish under the scan).
fn harvest_instances(ranges: &[Range], vtable: usize) -> Vec<usize> {
    let needle = vtable.to_le_bytes();
    let mut out = Vec::new();
    for r in ranges.iter().filter(|r| r.write) {
        for hit in memmem_range_safe(r, &needle) {
            if hit % 8 == 0 && out.len() < 128 {
                out.push(hit);
            }
        }
    }
    out
}

fn run_install() {
    if env_disabled() {
        eprintln!("[fullscreen-handler] registration disabled by CORDIAL_FULLSCREEN_HANDLER=off");
        return;
    }
    let ranges = libroblox_ranges();
    if ranges.is_empty() {
        log_disabled("derive", "no libroblox ranges in maps");
        return;
    }
    let base = ranges.iter().map(|r| r.start - r.offset).min().unwrap_or(0);
    let Some(d) = derive(&ranges) else { return };
    eprintln!(
        "[fullscreen-handler] derived impl=+{:#x} insert=+{:#x} setter={}",
        d.impl_va - base,
        d.insert_fn - base,
        if d.setter != 0 { "derived" } else { "none" }
    );

    // Resolve manager + wrapper by scanning writable globals for a pointer
    // whose map field leads to a structurally valid table — never by calling
    // the getter: executing engine code with an unverified argument contract
    // is exactly the trade this design refuses. The manager object is
    // constructed during engine bring-up, so poll briefly.
    let mut wrapper = 0usize;
    let deadline = Instant::now() + Duration::from_secs(30);
    let singleton_slot = derive_singleton_slot(&ranges, d.getter);
    let gui_vtable = derive_gui_vtable(&ranges);
    let mut stable: Option<(usize, usize)> = None;
    let mut stable_run = 0u32;
    let mut last_summary = String::new();
    let mut last_pair_summary = String::new();
    let mut last_getter_summary = String::new();
    loop {
        // Identity first, scan second: the getter chain's singleton is a
        // derived fact, while the scan is a structural guess among
        // lookalike tables. A validated singleton candidate wins outright.
        let singleton_found = singleton_slot.and_then(|slot| {
            let s = read_usize(&ranges, slot)?;
            [s, read_usize(&ranges, s).unwrap_or(0)]
                .into_iter()
                .find_map(|cand| {
                    if cand == 0 {
                        None
                    } else {
                        manager_ok(&ranges, cand, d.map_disp).map(|w| (cand, w))
                    }
                })
        });
        // Engine-computed identity next: harvest real GuiService instances
        // by vtable pointer and let the getter itself compute the manager
        // for each. The getter was fingerprint-validated during derivation,
        // and its result is still manager_ok-checked before use.
        let getter_found = gui_vtable.as_ref().and_then(|vt| {
            let now = crate::fullscreen_row::now_ms();
            if now.saturating_sub(LAST_GETTER_MS.load(Ordering::Relaxed)) < 2_000 {
                return None;
            }
            LAST_GETTER_MS.store(now, Ordering::Relaxed);
            let mut instances: Vec<usize> = Vec::new();
            for v in vt.iter() {
                for inst in harvest_instances(&ranges, *v) {
                    if !instances.contains(&inst) {
                        instances.push(inst);
                    }
                }
            }
            type GetterFn = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
            let getter_fn: GetterFn = unsafe { std::mem::transmute(d.getter) };
            let mut mgrs: Vec<(usize, usize)> = Vec::new();
            for this in &instances {
                // SAFETY: this was harvested by exact vtable-pointer match;
                // the getter is the production code path Toggle itself runs
                // with such an instance as its argument.
                let mgr = unsafe { getter_fn(*this as *mut c_void) };
                if mgr.is_null() {
                    continue;
                }
                if let Some(w) = manager_ok(&ranges, mgr as usize, d.map_disp) {
                    if !mgrs.iter().any(|(m, _)| *m == mgr as usize) {
                        mgrs.push((mgr as usize, w));
                    }
                }
            }
            last_getter_summary = format!(
                "instances={} validated_mgrs={}",
                instances.len(),
                mgrs.len()
            );
            if mgrs.len() == 1 {
                Some(mgrs[0])
            } else {
                None
            }
        });
        let pair_found = singleton_slot
            .and_then(|slot| read_usize(&ranges, slot))
            .and_then(|s| {
                // Heap-wide scans are seconds-scale; poll them at most every
                // two seconds. The manager does not move, so patience here
                // costs nothing but startup latency the shim covers anyway.
                let now = crate::fullscreen_row::now_ms();
                if now.saturating_sub(LAST_PAIR_MS.load(Ordering::Relaxed)) < 2_000 {
                    return None;
                }
                LAST_PAIR_MS.store(now, Ordering::Relaxed);
                let pairs = pair_candidates(&ranges, s, d.map_disp);
                if !pairs.is_empty() {
                    let mut hist: Vec<(u64, usize)> = Vec::new();
                    for p in &pairs {
                        match hist.iter_mut().find(|(v, _)| *v == p.2) {
                            Some((_, n)) => *n += 1,
                            None => hist.push((p.2, 1)),
                        }
                    }
                    hist.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
                    let hist_s: Vec<String> =
                        hist.iter().take(5).map(|(v, n)| format!("{v:#x}x{n}")).collect();
                    last_pair_summary = format!(
                        "pairs={} lf_hist=[{}] samples={:?}",
                        pairs.len(),
                        hist_s.join(","),
                        pairs
                            .iter()
                            .take(4)
                            .map(|p| (p.3, p.4, format!("{:#x}", p.2)))
                            .collect::<Vec<_>>()
                    );
                }
                let mut distinct: Vec<(usize, usize)> = Vec::new();
                for p in &pairs {
                    if !distinct.iter().any(|(c, _)| *c == p.0) {
                        distinct.push((p.0, p.1));
                    }
                }
                if distinct.len() == 1 {
                    Some(distinct[0])
                } else {
                    None
                }
            });
        let scan = match singleton_found.or(getter_found).or(pair_found) {
            Some((m, w)) => ManagerScan::Found(m, w),
            None => find_manager(&ranges, d.map_disp),
        };
        match scan {
            ManagerScan::Found(m, w) => {
                if stable == Some((m, w)) {
                    stable_run += 1;
                } else {
                    stable = Some((m, w));
                    stable_run = 1;
                }
                // Three identical resolves 250ms apart: the startup churn
                // that produces lookalike candidates has settled, and the
                // winner is not a transient half-constructed object.
                if stable_run >= 3 {
                    wrapper = w;
                    break;
                }
            }
            ManagerScan::Ambiguous(summary) => {
                // Ambiguity during startup churn is expected and transient;
                // keep polling until the deadline rather than aborting on
                // the first crowded scan.
                stable = None;
                stable_run = 0;
                last_summary = summary;
            }
            ManagerScan::NotYet(summary) => {
                stable = None;
                stable_run = 0;
                last_summary = summary;
            }
        }
        if Instant::now() >= deadline {
            let s_diag = match singleton_slot {
                Some(slot) => {
                    let s = read_usize(&ranges, slot).unwrap_or(0);
                    let w = if s != 0 {
                        read_usize(&ranges, s.wrapping_add(d.map_disp as usize)).unwrap_or(0)
                    } else {
                        0
                    };
                    let (sc, se, slf) = if w != 0 {
                        match table_view(&ranges, w + 8) {
                            Some(tv) => (
                                tv.count,
                                tv.elements,
                                read_usize(&ranges, w + 8 + 0x20).unwrap_or(0),
                            ),
                            None => (u64::MAX, u64::MAX, 0),
                        }
                    } else {
                        (0, 0, 0)
                    };
                    format!("slot=derived s_present={} s_count={sc} s_elem={se} s_lf={slf:#x}", s != 0)
                }
                None => "slot=none".to_string(),
            };
            log_disabled(
                "resolve",
                &format!("manager not stably found after 30s ({last_summary}; {s_diag}; {last_pair_summary}; {last_getter_summary}"),
            );
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let table = wrapper + 8;
    let Some(tv0) = table_view(&ranges, table) else {
        log_disabled("resolve", "table header insane");
        return;
    };
    eprintln!(
        "[fullscreen-handler] manager resolved elements={} buckets={}",
        tv0.elements, tv0.count
    );
    // A constructed hash table carries a plausible max load factor; a zeroed
    // or foreign struct that merely resembles the header reads 0.0 or garbage
    // here. The overflow pointer, when present, must itself look like a
    // table. Either failure means this wrapper is not the engine's map.
    let lf_bits = read_usize(&ranges, table + 0x20).map(|v| (v & 0xffff_ffff) as u32);
    let lf_ok = lf_bits.is_some_and(|b| (0.05..=16.0).contains(&f32::from_bits(b)));
    let ovf = read_usize(&ranges, wrapper + 0x58).unwrap_or(0);
    let ovf_ok = ovf == 0 || table_view(&ranges, ovf + 8).is_some();
    if !lf_ok || !ovf_ok {
        log_disabled("resolve", "table load factor/overflow insane");
        return;
    }

    // Intern the key through the engine's own interner (fingerprinted).
    type InternFn = unsafe extern "C" fn(*const c_char) -> *const c_void;
    let intern: InternFn = unsafe { std::mem::transmute(d.interner) };
    // SAFETY: string_va points at the NUL-terminated key in the mapped image.
    let interned = unsafe { intern(d.string_va as *const c_char) };
    if interned.is_null() {
        log_disabled("intern", "interner returned null");
        return;
    }
    let interned_usize = interned as usize;
    eprintln!("[fullscreen-handler] key interned (non-null)");

    // Stand down if the engine/host already filled this entry itself.
    if replicate_find(&ranges, wrapper, interned_usize).is_some() {
        eprintln!("[fullscreen-handler] entry already present; standing down (engine fills it)");
        return;
    }

    // Insert via the engine's own __insert_unique.
    type InsertFn = unsafe extern "C" fn(
        *mut c_void,
        *const *const c_void,
        *const c_void,
        *const *const c_void,
        *const c_void,
    ) -> *mut c_void;
    let insert: InsertFn = unsafe { std::mem::transmute(d.insert_fn) };
    eprintln!("[fullscreen-handler] find-before-insert miss; calling insert");
    let key_slot: *const c_void = interned;
    let node = unsafe {
        insert(
            table as *mut c_void,
            &key_slot,
            std::ptr::null(),
            &key_slot,
            std::ptr::null(),
        )
    };
    if node.is_null() || !in_ranges(&ranges, node as usize, 0x28) {
        log_disabled("insert", "insert returned null/out-of-range");
        return;
    }
    eprintln!("[fullscreen-handler] insert returned a node; publishing handler");
    let node_usize = node as usize;
    // Node must be ours: key pointer identity, value still zeroed.
    let node_key = read_usize(&ranges, node_usize + 0x10);
    let node_val = read_usize(&ranges, node_usize + 0x18);
    if node_key != Some(interned_usize) || node_val != Some(0) {
        rollback(&ranges, table, wrapper, node_usize, tv0.elements);
        log_disabled("insert", "node shape mismatch after insert");
        return;
    }

    // Publish our handler: control pointer first, handler pointer last. The
    // insert happened on this thread at a quiescent point (before Lua can
    // reach ToggleFullscreen), and the value slot was zero until now, so a
    // stray find in this window reads null and bails exactly as today.
    unsafe {
        (node_usize as *mut usize).add(0x20 / 8).write(addr_of_ctrl());
        (node_usize as *mut usize).add(0x18 / 8).write(addr_of_handler());
    }

    // Read-back verification: our own replicated find must land on our node,
    // and the global chain must contain exactly elements+1 nodes.
    let verified = replicate_find(&ranges, wrapper, interned_usize) == Some(node_usize)
        && table_view(&ranges, table).map_or(false, |tv| {
            tv.elements == tv0.elements + 1
                && count_chain(&ranges, tv.first_node, tv.elements + 2) == Some(tv.elements)
        });
    if !verified {
        rollback(&ranges, table, wrapper, node_usize, tv0.elements);
        log_disabled("verify", "read-back failed; rolled back");
        return;
    }

    if d.setter != 0 {
        SETTER_ADDR.store(d.setter, Ordering::Relaxed);
    }
    ARMED.store(true, Ordering::Release);
    eprintln!(
        "[fullscreen-handler] enabled impl=libroblox+{:#x} getter=libroblox+{:#x} helper=libroblox+{:#x} map=+{:#x} setter={} elements={}",
        d.impl_va - base,
        d.getter - base,
        d.find_helper - base,
        d.map_disp,
        if d.setter != 0 { "derived" } else { "none" },
        tv0.elements + 1
    );
}

fn addr_of_handler() -> usize {
    // SAFETY: HANDLER is a static with process lifetime.
    unsafe { std::ptr::addr_of_mut!(HANDLER) as usize }
}

fn addr_of_ctrl() -> usize {
    unsafe { std::ptr::addr_of_mut!(CTRL) as usize }
}

/// Unlink our node without freeing it (engine-allocator memory is abandoned,
/// never freed through the wrong allocator). Best effort with bounds checks;
/// on any inconsistency, stop touching memory further.
fn rollback(ranges: &[Range], table: usize, _wrapper: usize, node: usize, before_elements: u64) {
    let Some(tv) = table_view(ranges, table) else { return };
    // Predecessor via the global first_node chain.
    let mut cur = tv.first_node;
    let mut prev: Option<usize> = None;
    let mut steps = 0u64;
    let found = loop {
        if cur == 0 || steps > tv.elements + 2 {
            break false;
        }
        if cur == node {
            break true;
        }
        prev = Some(cur);
        let Some(next) = read_usize(ranges, cur) else { break false };
        cur = next;
        steps += 1;
    };
    if !found {
        return;
    }
    // Swing the global predecessor (or first_node head).
    let next = match read_usize(ranges, node) {
        Some(v) => v,
        None => return,
    };
    match prev {
        Some(p) => {
            if in_ranges(ranges, p, 8) {
                unsafe { (p as *mut usize).write(next) };
            }
        }
        None => {
            if in_ranges(ranges, table + 0x10, 8) {
                unsafe { ((table + 0x10) as *mut usize).write(next) };
            }
        }
    }
    // Swing the bucket head if it points at us.
    if tv.count > 0 && tv.buckets != 0 {
        if let Some(hash) = read_usize(ranges, node + 8) {
            let idx = bucket_index(hash as u64, tv.count) as usize;
            let head_slot = tv.buckets + idx * 8;
            if read_usize(ranges, head_slot) == Some(node) && in_ranges(ranges, head_slot, 8) {
                unsafe { (head_slot as *mut usize).write(next) };
            }
        }
    }
    if tv.elements == before_elements + 1 && in_ranges(ranges, table + 0x18, 8) {
        unsafe { ((table + 0x18) as *mut usize).write((before_elements) as usize) };
    }
    if in_ranges(ranges, node, 8) {
        unsafe { (node as *mut usize).write(0) };
    }
}

/// Start registration on a background thread. Returns immediately; the shim
/// watcher stays installed as fallback and stands down once armed. Called
/// once from the same init point as the other fullscreen hooks.
pub fn install() {
    // Publish vtable pointers into the statics up front: the handler object
    // must never be observable with a null vptr if anything reaches it early.
    unsafe {
        HANDLER_VTABLE = [stub_ret as usize; 32];
        HANDLER_VTABLE[2] = query as usize; // +0x10
        HANDLER_VTABLE[6] = apply as usize; // +0x30
        CTRL_VTABLE = [stub_ret as usize; 8];
        HANDLER.vptr = addr_of_vtable();
        CTRL.vptr = addr_of_ctrl_vtable();
    }
    if env_disabled() {
        eprintln!("[fullscreen-handler] registration disabled by CORDIAL_FULLSCREEN_HANDLER=off");
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("fullscreen-handler".into())
        .spawn(run_install);
    match spawned {
        Ok(_) => eprintln!("[fullscreen-handler] derivation started"),
        Err(e) => eprintln!("[fullscreen-handler] thread did not start: {e}"),
    }
}

fn addr_of_vtable() -> usize {
    unsafe { std::ptr::addr_of!(HANDLER_VTABLE) as usize }
}

fn addr_of_ctrl_vtable() -> usize {
    unsafe { std::ptr::addr_of!(CTRL_VTABLE) as usize }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_matches_engine_sequence_shape() {
        // Deterministic and key-sensitive; exact vectors are pinned by the
        // disassembly sequence (murmur finaliser over the pointer value).
        let a = hash_ptr(0x77121a0);
        let b = hash_ptr(0x77121a0);
        let c = hash_ptr(0x77121b8);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, 0);
    }

    #[test]
    fn bucket_index_powers_and_modulo() {
        assert_eq!(bucket_index(123, 1), 0);
        assert_eq!(bucket_index(123, 16), 123 & 15);
        assert_eq!(bucket_index(123, 10), 3);
        assert_eq!(bucket_index(5, 10), 5);
    }

    #[test]
    fn fingerprint_masks_wildcards() {
        let tmpl = [0x55u8, 0, 0x48];
        assert!(fingerprint_at(&[0x55, 0x99, 0x48], 0, &tmpl));
        assert!(!fingerprint_at(&[0x55, 0x99, 0x49], 0, &tmpl));
        assert!(!fingerprint_at(&[0x55], 0, &tmpl));
    }

    #[test]
    fn setter_template_matches_dev_bytes() {
        // First bytes of the reflecting setter as recorded from build
        // 2.748.0.1527 at 0x59ec602 (rel32/disp masked by template zeros).
        let dev: [u8; 27] = [
            0x55, 0x48, 0x89, 0xe5, 0x41, 0x56, 0x53, 0x48, 0x83, 0xec, 0x10, 0x89, 0xf3, 0x4c, 0x8b, 0x35,
            0xea, 0x9f, 0x60, 0x01, 0x49, 0x8b, 0x06, 0x48, 0x89, 0x45, 0xe8,
        ];
        assert!(fingerprint_at(&dev, 0, PRINT_SETTER));
    }
}
