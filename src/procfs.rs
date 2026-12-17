//! Reading and parsing process memory layouts from `/proc`.
//!
//! Everything here is synchronous file IO; callers in async contexts should
//! wrap it in `tokio::task::spawn_blocking`.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Serialize, Serializer};

/// What a mapping is used for, inferred from its pathname.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RegionKind {
    /// The main thread's stack (`[stack]`).
    Stack,
    /// The `brk` heap (`[heap]`).
    Heap,
    /// The executable image itself.
    Binary,
    /// A shared library (`*.so`, `*.so.N`).
    Library,
    /// Any other file-backed mapping.
    File,
    /// Anonymous memory: mmap'd heap arenas, thread stacks, JIT pages, ...
    Anonymous,
    /// Kernel-provided pages: `[vdso]`, `[vvar]`, `[vsyscall]`, ...
    Kernel,
}

/// A single virtual memory area of a process.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Region {
    /// First address, serialized as a `0x…` hex string because user-space
    /// addresses do not fit in a JavaScript number.
    #[serde(serialize_with = "hex")]
    pub start: u64,
    /// One past the last address, serialized as hex.
    #[serde(serialize_with = "hex")]
    pub end: u64,
    /// `end - start`, in bytes.
    pub size: u64,
    /// Permission string, e.g. `r-xp`.
    pub perms: String,
    /// Offset into the backing file.
    pub offset: u64,
    /// Backing device as `major:minor`.
    pub dev: String,
    /// Backing inode, `0` for anonymous memory.
    pub inode: u64,
    /// Pathname or pseudo-name such as `[heap]`; `None` for anonymous memory.
    pub path: Option<String>,
    /// Classification of the mapping.
    pub kind: RegionKind,
    /// Resident set size in KiB (from `smaps`).
    pub rss_kb: u64,
    /// Proportional set size in KiB (from `smaps`).
    pub pss_kb: u64,
    /// Swapped-out memory in KiB (from `smaps`).
    pub swap_kb: u64,
}

fn hex<S: Serializer>(v: &u64, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&format!("{v:#x}"))
}

/// Totals for one [`RegionKind`].
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct KindTotals {
    pub regions: usize,
    pub size: u64,
    pub rss_kb: u64,
}

/// A point-in-time view of a process's address space.
#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub pid: u32,
    pub comm: String,
    pub exe: Option<String>,
    pub cmdline: String,
    /// Milliseconds since the Unix epoch when the snapshot was taken.
    pub timestamp_ms: u64,
    /// Regions in ascending address order.
    pub regions: Vec<Region>,
    /// Total mapped virtual memory, in bytes.
    pub vsz: u64,
    /// Total resident memory, in KiB.
    pub rss_kb: u64,
    pub by_kind: BTreeMap<RegionKind, KindTotals>,
}

/// A row in the process list.
#[derive(Debug, Clone, Serialize)]
pub struct ProcessInfo {
    pub pid: u32,
    pub comm: String,
    pub uid: Option<u32>,
    pub rss_kb: u64,
    /// Whether this server is allowed to read the process's memory map.
    pub readable: bool,
}

/// Root of the proc filesystem. Overridable so tests can use fixtures.
#[derive(Debug, Clone)]
pub struct ProcFs {
    root: PathBuf,
}

impl Default for ProcFs {
    fn default() -> Self {
        Self::new("/proc")
    }
}

impl ProcFs {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn pid_dir(&self, pid: u32) -> PathBuf {
        self.root.join(pid.to_string())
    }

    /// Lists user-space processes (kernel threads, which have no memory map,
    /// are skipped), sorted by resident memory, largest first.
    pub fn processes(&self) -> io::Result<Vec<ProcessInfo>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let Ok(entry) = entry else { continue };
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            // Processes can exit while we walk the directory; skip them.
            let Ok(status) = fs::read_to_string(entry.path().join("status")) else {
                continue;
            };
            let Some(info) = parse_status(pid, &status) else {
                continue; // kernel thread
            };
            let readable = fs::File::open(entry.path().join("smaps")).is_ok();
            out.push(ProcessInfo { readable, ..info });
        }
        out.sort_by(|a, b| b.rss_kb.cmp(&a.rss_kb).then(a.pid.cmp(&b.pid)));
        Ok(out)
    }

    /// Takes a [`Snapshot`] of one process.
    pub fn snapshot(&self, pid: u32) -> io::Result<Snapshot> {
        let dir = self.pid_dir(pid);
        let smaps = fs::read_to_string(dir.join("smaps"))?;
        let exe = read_link_string(&dir.join("exe"));
        let comm = fs::read_to_string(dir.join("comm"))
            .map(|s| s.trim_end().to_owned())
            .unwrap_or_default();
        let cmdline = fs::read(dir.join("cmdline"))
            .map(|b| {
                String::from_utf8_lossy(&b)
                    .split('\0')
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();

        let regions = parse_smaps(&smaps, exe.as_deref());
        let mut by_kind: BTreeMap<RegionKind, KindTotals> = BTreeMap::new();
        for r in &regions {
            let t = by_kind.entry(r.kind).or_default();
            t.regions += 1;
            t.size += r.size;
            t.rss_kb += r.rss_kb;
        }
        let timestamp_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);

        Ok(Snapshot {
            pid,
            comm,
            exe,
            cmdline,
            timestamp_ms,
            vsz: regions.iter().map(|r| r.size).sum(),
            rss_kb: regions.iter().map(|r| r.rss_kb).sum(),
            regions,
            by_kind,
        })
    }
}

fn read_link_string(path: &Path) -> Option<String> {
    fs::read_link(path)
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

/// Parses `/proc/<pid>/status`. Returns `None` for kernel threads.
fn parse_status(pid: u32, status: &str) -> Option<ProcessInfo> {
    let mut comm = String::new();
    let mut uid = None;
    let mut rss_kb = None;
    for line in status.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key {
            "Name" => comm = value.to_owned(),
            "Uid" => uid = value.split_whitespace().next().and_then(|v| v.parse().ok()),
            "VmRSS" => rss_kb = value.split_whitespace().next().and_then(|v| v.parse().ok()),
            _ => {}
        }
    }
    Some(ProcessInfo {
        pid,
        comm,
        uid,
        rss_kb: rss_kb?,
        readable: false,
    })
}

/// Parses one header line of `/proc/<pid>/maps` or `/proc/<pid>/smaps`:
///
/// ```text
/// 7f1c2a400000-7f1c2a428000 r--p 00000000 103:02 1311204   /usr/lib/libc.so.6
/// ```
pub fn parse_map_line(line: &str, exe: Option<&str>) -> Option<Region> {
    let mut rest = line;
    let mut field = || {
        rest = rest.trim_start();
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let (f, r) = rest.split_at(end);
        rest = r;
        f
    };
    let range = field();
    let perms = field();
    let offset = field();
    let dev = field();
    let inode = field();

    let (start, end) = range.split_once('-')?;
    let start = u64::from_str_radix(start, 16).ok()?;
    let end = u64::from_str_radix(end, 16).ok()?;
    if end < start || perms.len() != 4 {
        return None;
    }
    let path = rest.trim();
    let path = (!path.is_empty()).then(|| path.to_owned());
    let kind = classify(path.as_deref(), exe);

    Some(Region {
        start,
        end,
        size: end - start,
        perms: perms.to_owned(),
        offset: u64::from_str_radix(offset, 16).ok()?,
        dev: dev.to_owned(),
        inode: inode.parse().ok()?,
        path,
        kind,
        rss_kb: 0,
        pss_kb: 0,
        swap_kb: 0,
    })
}

/// Infers a [`RegionKind`] from a mapping's pathname.
pub fn classify(path: Option<&str>, exe: Option<&str>) -> RegionKind {
    let Some(path) = path else {
        return RegionKind::Anonymous;
    };
    if path == "[stack]" || path.starts_with("[stack:") {
        return RegionKind::Stack;
    }
    if path == "[heap]" {
        return RegionKind::Heap;
    }
    if path.starts_with("[anon") {
        // Named anonymous memory (`[anon:name]`, `[anon_shmem:name]`).
        return RegionKind::Anonymous;
    }
    if path.starts_with('[') {
        return RegionKind::Kernel;
    }
    let bare = path.strip_suffix(" (deleted)").unwrap_or(path);
    if exe.is_some_and(|e| e.strip_suffix(" (deleted)").unwrap_or(e) == bare) {
        return RegionKind::Binary;
    }
    let file_name = bare.rsplit('/').next().unwrap_or(bare);
    if file_name.ends_with(".so") || file_name.contains(".so.") {
        return RegionKind::Library;
    }
    RegionKind::File
}

/// Parses the full contents of `/proc/<pid>/smaps`.
///
/// Also accepts plain `maps` content, in which case the memory counters stay 0.
pub fn parse_smaps(text: &str, exe: Option<&str>) -> Vec<Region> {
    let mut regions: Vec<Region> = Vec::new();
    for line in text.lines() {
        let first = line.split_whitespace().next().unwrap_or("");
        if first.ends_with(':') {
            let Some(region) = regions.last_mut() else {
                continue;
            };
            let kb = || {
                line[first.len()..]
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(0)
            };
            match first {
                "Rss:" => region.rss_kb = kb(),
                "Pss:" => region.pss_kb = kb(),
                "Swap:" => region.swap_kb = kb(),
                _ => {}
            }
        } else if let Some(region) = parse_map_line(line, exe) {
            regions.push(region);
        }
    }
    regions
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = "/usr/bin/cat";

    #[test]
    fn parses_file_backed_line() {
        let r = parse_map_line(
            "55d0c3a00000-55d0c3a02000 r--p 00000000 103:02 1311204                   /usr/bin/cat",
            Some(EXE),
        )
        .unwrap();
        assert_eq!(r.start, 0x55d0c3a00000);
        assert_eq!(r.end, 0x55d0c3a02000);
        assert_eq!(r.size, 0x2000);
        assert_eq!(r.perms, "r--p");
        assert_eq!(r.dev, "103:02");
        assert_eq!(r.inode, 1311204);
        assert_eq!(r.path.as_deref(), Some("/usr/bin/cat"));
        assert_eq!(r.kind, RegionKind::Binary);
    }

    #[test]
    fn parses_anonymous_line() {
        let r = parse_map_line("7f1c2a3fd000-7f1c2a400000 rw-p 00000000 00:00 0 ", None).unwrap();
        assert_eq!(r.path, None);
        assert_eq!(r.kind, RegionKind::Anonymous);
    }

    #[test]
    fn keeps_spaces_in_paths() {
        let r = parse_map_line(
            "7f0000000000-7f0000001000 r--s 00000000 08:01 42   /tmp/my file.dat (deleted)",
            None,
        )
        .unwrap();
        assert_eq!(r.path.as_deref(), Some("/tmp/my file.dat (deleted)"));
        assert_eq!(r.kind, RegionKind::File);
    }

    #[test]
    fn handles_top_of_address_space() {
        let r = parse_map_line(
            "ffffffffff600000-ffffffffff601000 --xp 00000000 00:00 0  [vsyscall]",
            None,
        )
        .unwrap();
        assert_eq!(r.kind, RegionKind::Kernel);
        assert_eq!(
            serde_json::to_value(&r).unwrap()["start"],
            "0xffffffffff600000"
        );
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_map_line("Rss:  4 kB", None).is_none());
        assert!(parse_map_line("", None).is_none());
        assert!(parse_map_line("zzzz-0000 r--p 0 0:0 0", None).is_none());
    }

    #[test]
    fn classifies_paths() {
        use RegionKind::*;
        let c = |p| classify(Some(p), Some(EXE));
        assert_eq!(c("[stack]"), Stack);
        assert_eq!(c("[stack:1234]"), Stack);
        assert_eq!(c("[heap]"), Heap);
        assert_eq!(c("[vdso]"), Kernel);
        assert_eq!(c("[vvar]"), Kernel);
        assert_eq!(c("[anon:glibc malloc]"), Anonymous);
        assert_eq!(c("/usr/lib/x86_64-linux-gnu/libc.so.6"), Library);
        assert_eq!(c("/usr/lib/ld-linux-x86-64.so.2"), Library);
        assert_eq!(c("/usr/lib/libfoo.so"), Library);
        assert_eq!(c("/usr/bin/cat (deleted)"), Binary);
        assert_eq!(c("/usr/share/locale/locale-archive"), File);
        assert_eq!(classify(None, None), Anonymous);
    }

    #[test]
    fn parses_smaps_counters() {
        let smaps = "\
55d0c3a00000-55d0c3a02000 r--p 00000000 103:02 1311204   /usr/bin/cat
Size:                  8 kB
Rss:                   8 kB
Pss:                   4 kB
Swap:                  0 kB
VmFlags: rd mr mw me dw sd
55d0c4b5e000-55d0c4b7f000 rw-p 00000000 00:00 0          [heap]
Size:                132 kB
Rss:                  12 kB
Pss:                  12 kB
Swap:                  4 kB
VmFlags: rd wr mr mw me ac sd
";
        let regions = parse_smaps(smaps, Some(EXE));
        assert_eq!(regions.len(), 2);
        assert_eq!((regions[0].rss_kb, regions[0].pss_kb), (8, 4));
        assert_eq!(regions[1].kind, RegionKind::Heap);
        assert_eq!((regions[1].rss_kb, regions[1].swap_kb), (12, 4));
    }

    #[test]
    fn status_skips_kernel_threads() {
        let kthread = "Name:\tkworker/0:1\nUid:\t0\t0\t0\t0\n";
        assert!(parse_status(7, kthread).is_none());
        let user = "Name:\tbash\nUid:\t1000\t1000\t1000\t1000\nVmRSS:\t    5120 kB\n";
        let info = parse_status(42, user).unwrap();
        assert_eq!(
            (info.comm.as_str(), info.uid, info.rss_kb),
            ("bash", Some(1000), 5120)
        );
    }

    #[test]
    fn snapshots_own_process() {
        let snap = ProcFs::default().snapshot(std::process::id()).unwrap();
        assert!(!snap.regions.is_empty());
        assert!(snap.regions.windows(2).all(|w| w[0].end <= w[1].start));
        assert!(snap.by_kind.contains_key(&RegionKind::Stack));
        assert!(snap.by_kind.contains_key(&RegionKind::Binary));
        assert!(snap.rss_kb > 0);
    }
}
