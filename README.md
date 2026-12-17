# memscope

[![CI](https://github.com/otisranson/memscope/actions/workflows/ci.yml/badge.svg)](https://github.com/otisranson/memscope/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/otisranson/memscope?sort=semver)](https://github.com/otisranson/memscope/releases)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
![Platform: Linux](https://img.shields.io/badge/platform-linux-lightgrey.svg)

Watch a Linux process's virtual address space, including its stack, heap, binary, shared libraries and anonymous mappings, update live in your browser.

memscope is a small Rust web service ([axum](https://github.com/tokio-rs/axum)). It reads `/proc/<pid>/smaps`, classifies every mapping, and streams snapshots to a single-page UI over Server-Sent Events.

![memscope watching the bundled churn example](docs/screenshot.png)

## Features

- **Live address-space map**: every region from the top of memory down, the way the classic process-layout diagram is drawn. It shows the address range, a log-scale size bar with resident memory filled in, permissions and backing file. Unmapped gaps are labelled with their size.
- **Change highlighting**: new mappings flash green and regions whose resident size changed flash yellow, so you can see `mmap`, `brk` and thread stacks come and go.
- **Summaries**: virtual size, RSS, and stack, heap, anonymous and library totals, plus an RSS-over-time sparkline.
- **Filter by kind**: click a legend chip to hide stacks, heap, binary, libraries, files, anonymous or kernel (`[vdso]`, `[vvar]`, `[vsyscall]`) regions.
- **Process picker**: all user-space processes sorted by RSS. 🔒 marks processes you aren't allowed to inspect.
- **JSON + SSE API** if you would rather script it than look at it.

## Quick start

```sh
git clone https://github.com/otisranson/memscope
cd memscope
cargo run --release
# → memscope listening on http://127.0.0.1:7878
```

Open <http://127.0.0.1:7878> and pick a process. Need something that moves? In another terminal, run:

```sh
cargo run --release --example churn
```

It grows and frees heap memory and spawns short-lived threads, so the map changes every second.

Prebuilt static binaries for x86_64 and aarch64 Linux are attached to each [release](https://github.com/otisranson/memscope/releases).

### Options

```
memscope [OPTIONS]

  -b, --bind <ADDR>             Address to listen on [env: MEMSCOPE_BIND] [default: 127.0.0.1:7878]
  -i, --interval-ms <MS>        Default refresh interval for live streams [default: 500]
```

Set `RUST_LOG=debug` for more log output.

## Permissions

The kernel only shows a process's memory map to callers with ptrace-read access to it. In practice, that means processes running as your own user (setuid and other non-dumpable processes are excluded). To inspect everything, run as root or grant the capability:

```sh
sudo setcap cap_sys_ptrace+ep target/release/memscope
```

## Security

A process's memory map reveals where its code and data live, which defeats ASLR. memscope binds to `127.0.0.1` by default and has no authentication. Don't expose it on a network you don't trust. If you bind to a non-loopback address, it logs a warning.

## API

| Method & path | Description |
| --- | --- |
| `GET /api/processes` | User-space processes: `pid`, `comm`, `uid`, `rss_kb`, `readable`. |
| `GET /api/processes/{pid}` | One snapshot of the process's address space. |
| `GET /api/processes/{pid}/stream?interval_ms=500` | SSE stream: a `snapshot` event per interval (100 ms to 10 s), then an `exit` event when the process goes away. |
| `GET /healthz` | Liveness check. |

Errors come back as `{"error": "..."}`: `404` for a missing process, `403` when you can't read it.

A snapshot looks like this. Addresses are hex strings because 64-bit addresses don't fit in a JavaScript number.

```json
{
  "pid": 4242, "comm": "churn", "exe": "/…/churn", "cmdline": "./churn",
  "timestamp_ms": 1797552000000, "vsz": 174063616, "rss_kb": 33280,
  "by_kind": { "heap": { "regions": 1, "size": 30408704, "rss_kb": 29696 }, "…": {} },
  "regions": [
    {
      "start": "0x5d1f3c2a1000", "end": "0x5d1f3df52000", "size": 30408704,
      "perms": "rw-p", "offset": 0, "dev": "00:00", "inode": 0, "path": "[heap]",
      "kind": "heap", "rss_kb": 29696, "pss_kb": 29696, "swap_kb": 0
    }
  ]
}
```

Watch from the terminal:

```sh
curl -N localhost:7878/api/processes/$(pgrep -n firefox)/stream
```

## How regions are classified

| Kind | Rule |
| --- | --- |
| `stack` | `[stack]`, the main thread's stack (thread stacks are anonymous mappings) |
| `heap` | `[heap]`, memory grown with `brk` |
| `binary` | backed by the process's own executable (`/proc/<pid>/exe`) |
| `library` | backed by a `*.so` / `*.so.N` file |
| `file` | any other file-backed mapping (locale archives, caches, mmap'd data) |
| `anonymous` | no backing file, including `[anon:name]`: `malloc` arenas, thread stacks, JIT code |
| `kernel` | other `[…]` pseudo-mappings: `[vdso]`, `[vvar]`, `[vsyscall]` |

## Development

```sh
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test
```

The UI is one dependency-free file, [`static/index.html`](static/index.html), compiled into the binary with `include_str!`. Rebuild to see changes.

To cut a release, push a `v*` tag. The release workflow builds static musl binaries for x86_64 and aarch64 and attaches them to a GitHub release.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
