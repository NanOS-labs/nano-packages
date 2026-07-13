# nano-packages — `nap`, the NanOS package manager

- `client/` — `nap` + `napcore`: a `no_std` Rust (`core`+`alloc`) client built as a staticlib
  and linked into a NanOS `.nxe` (BSD sockets + POSIX file I/O via libc.ndl).
- `server/` — the Django package registry.
- `docs/` — design + implementation plan.

## Status / architecture note (2026-07-13)

The client was built for the **retired i686-nanos target** (`client/i686-nanos.json`,
32-bit syscall glue in `nap/src/nanos.rs`). NanOS is x86_64-only since 2026-07-13
(`NanOS/docs/superpowers/plans/2026-07-13-i686-retirement.md`), so **porting the client to
`x86_64-nanos` is the documented follow-up**: swap the target spec (see
`NanOS/user/rust/x86_64-nanos.json` — the rsexp app uses it), port the syscall glue to the
64-bit ABI (`syscall` instruction, LP64 — see how `user/rust/libnwui-rs` + rsexp link against
libc.ndl with mknx64), and relink. The server is arch-independent.
