# file-reads example

A native mod that shows what the file hooks (ABI 2.6, `Session::file_hooks`) hand a mod. It
claims every file whose path ends with a suffix you choose, writes one log line per read of it,
and can save each read's bytes. The title is served the same bytes, counts and errors as without
it; the one trace it leaves is that a `ReadFile` of a claimed file zeroes the title's buffer past
the bytes read.

Use it to see which files the title reads, and when ("what does it load when I enter this
shop?"), or to save what a file holds after it is decoded. Its source, `src/lib.rs`, is a short
example of a watcher: claiming in `on_open`, `on_close`, and reading the bytes in `after_read`.
The rules every watcher follows are in the doc comments of `FileHooks`, `FileWatcher`,
`ReadInfo` and `ReadPlan` in `crates/pengvin-mod/src/session.rs`.

## Build

```sh
cargo build --release --manifest-path examples/file-reads/Cargo.toml
```

This writes `examples/file-reads/target/release/libfile_reads.so`. The crate is not part of the
workspace.

## Install

1. Copy the library into your native mods folder under a name of your choice; the mod's ini and
   log take the same name:

   ```
   <mods-folder>/file-reads.so
   <mods-folder>/file-reads.ini
   ```

2. Write `file-reads.ini`:

   ```ini
   # The end of the path of the file to watch. Case and slash direction do not matter.
   suffix = example.pak
   # 1: also save each read's bytes into
   #    <mods-folder>/.data/file-reads/<claim>-<offset>-<length>.bin
   dump = 0
   ```

   With no ini, or no `suffix`, the mod loads and watches nothing.

3. Point PengVIn at the folder, in `~/.config/PengVIn/config.toml`:

   ```toml
   [dev]
   asi = "/path/to/mods-folder"
   ```

   or for one run with `--set dev.asi=/path/to/mods-folder`. Mods do not load on downtown or
   flight route runs.

## What it logs

Lines go to `<mods-folder>/file-reads.log`. For an invented file they look like this:

```
file-reads: watching paths ending in "example.pak"
file-reads: #1 open D:\content\example.pak (1048576 bytes)
file-reads: #1 ReadFile stored offset=0 source=64 destination=64 out=64 filled=64 at=0x2a41f000
file-reads: #1 DirectStorage zlib offset=4096 source=812 destination=2048 out=2048 filled=2048 at=0x2b3c0000 "a name"
file-reads: #1 DirectStorage bcpack1 offset=8192 source=3100 destination=16384 out=16384 filled=16384
file-reads: #1 closed
```

`#1` is the claim: one per open of a matching file. After the kind of read comes its
compression: `stored`, `zlib`, `bcpack` with its mode, or `zlib+bcpack` for a request that is
both. `out` is how many bytes the mod was handed and `filled` how many of them the file or the
decoder produced. `at` is where the bytes land in the title's memory, when they land at one
address. The quoted name is the title's own name for a DirectStorage request, when it gives one.

Saving (`dump = 1`) writes a file per read on the thread that reads, which slows loading. The
file is named by the claim, the offset and the length: a later read of the same claim at the same
offset and length overwrites the earlier file.
