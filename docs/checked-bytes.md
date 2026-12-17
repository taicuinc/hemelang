# Counting bytes and using checked buffers

Use a string for immutable data. Heme strings can include every byte value, including zero. A byte offset can fall inside a UTF-8 character.

```heme
import "std:text";

fn test_counts() -> bool {
  let data = "A\0B\nC\n";
  str_count_byte(data, 10, 1, 5) == 1 &&
  text_count_byte(data, 0) == 1 &&
  text_count_byte(data, 10) == 2
}
```

`str_count_byte(text: str, byte: i32, start: i32, end: i32) -> i32` is pure. It counts equal bytes from `start` inclusive to `end` exclusive. Empty, reversed, negative or out-of-bounds ranges return zero. The byte must be in `0..=255`, otherwise the result is zero. The function never clamps the range or wraps the target. `text_count_byte(text, byte)` in `std:text` counts the entire string.

The LLVM implementation accumulates up to 255 vectors of 64 bytes before widening the lane counts. The direct Linux x86-64 emitter uses 16-byte SSE2 vectors. Both handle the remaining bytes individually. Wasm32 and Wasm64 use a private scalar helper with no host imports. [ByteCount.lean](../proofs/ByteCount.lean) proves the reduction, accumulator bounds and read bounds in a model of these algorithms.

## Mutable bytes

Use an opaque `ByteBuffer` for bounded scratch storage or to reuse memory for I/O. These functions are built in. They require the `buffer` effect and work in strict mode. The following native program returns zero on success.

```heme
fn main() -> i32 with buffer {
  let bytes = buf_private(16i64);
  if buf_closed(bytes) { return 1; }
  let copy = bytes;
  let ok = buf_write_str(bytes, 1i64, "a\0b") &&
           buf_find_byte(bytes, 1i64, 3i64, 0) == 2i64;
  let result = buf_close(bytes);
  if ok && result == 0i64 && buf_closed(copy) { 0 } else { 2 }
}
```

Offsets and sizes are signed `i64` byte counts. All checked ranges must fit the live capacity. The position one past the end permits only a zero-length operation. A closed handle rejects even an empty range. [ByteScan.lean](../proofs/ByteScan.lean) proves the arithmetic behind the range checks and the packed digit and delimiter operations used by the tools. It also proves that each line start has a unique worker in the partition model and that the output reservation fits the selected records under the stated line and byte bounds.

| Operation | Result and additional effects |
| --- | --- |
| `buf_private(bytes)` | A zero-filled private mapping. Zero, negative or failed allocations give a closed handle. |
| `buf_shared(bytes)` | A zero-filled mapping shared across forked processes. Requires `process`. |
| `buf_map_file(fd, start, bytes)` | Private copy-on-write mapping of an existing regular file range. Requires `fs`. Use a page-aligned start, such as zero. Failure gives a closed handle. |
| `buf_size(b)`, `buf_closed(b)`, `buf_range(b, offset, size)` | Live capacity, closed state or range validity. Zero capacity means closed. |
| `buf_read_byte(b, offset)`, `buf_read_i64(b, offset)` | An unsigned byte as `i32`, or a little-endian 64-bit word. Invalid reads return `-1` or `0i64`, respectively. |
| `buf_text_word(text, offset)` | A checked little-endian word from a string, or `0i64` on an invalid read. |
| `buf_write_byte`, `buf_write_i64`, `buf_write_str` | Take a handle, destination offset and value. Return false on an invalid range. Byte stores use the low eight bits. |
| `buf_write_str_range(b, offset, text, start, n)` | Checks both ranges. The source start and length are `i32`. Returns a boolean. |
| `buf_string(b, offset)` | Copies an immutable snapshot from a four-byte little-endian length and payload. An empty or invalid record gives `""`. |
| `buf_count_byte(b, offset, size, byte)`, `buf_find_byte(b, offset, size, byte)` | Match count or first absolute byte offset as `i64`. Invalid ranges and invalid targets give zero or `-1i64`, respectively. A search miss also gives `-1i64`. |
| `buf_atomic_add_at(b, offset, delta)` | Adds to an aligned 64-bit word and returns its previous value. Invalid or misaligned access gives `-1i64`. |
| `buf_read(fd, b, offset, size)`, `buf_write(fd, b, offset, size)` | One I/O operation. Requires `fs`. Returns a byte count or negative errno, including `-22i64` for an invalid range. Handle short transfers and interruptions. |
| `buf_close(b)` | Invalidates all local copies before unmapping. Returns zero on success or a negative errno. A repeated close returns `-9i64`. |

**Lifetime and trust boundaries.** Copies share the same mapping and closed state within a process. Close each allocation explicitly, including on error paths. A forked process has its own handle state. Coordinate writes to shared bytes and keep mapped files stable for the life of the mapping. Concurrent truncation can fault a file mapping despite the original size check. Use `io_read_some` for a stream or a file another process may truncate. Strict checking enforces the public operations and effect list. It cannot guarantee resource cleanup, host correctness or process isolation. Wasm hosts must implement the requested imports.

## Discover, check and measure

```sh
heme capabilities --json
heme std --find text_count_byte --json
heme std png_stream --json
heme check examples/hwc.heme --strict --allow args,fs
heme check examples/hgrep.heme --strict --allow args,fs,buffer,process
cargo test --locked --release --test buffer_tests --test byte_count_tests
```

The capabilities JSON includes `byte_count` and `buffers.signatures`. The compiler derives the latter from the same definitions it type-checks. With the pinned Lean toolchain, pass `-- --include-ignored` to the test command to run both proof files and compare 192 Lean-generated counts on native and Wasm targets. The proofs cover the stated models. Integration tests exercise the compiler and executables.

From the compiler source checkout, build Heme and fetch the pinned Rust reference dependency once. The timed benchmark then builds both programs offline. It checks a weighted count against Python on every run and separately checks `hwc -l` against system `wc`. Timing includes process startup and input. Run on an idle machine.

```sh
cargo build --release --locked --bin heme
cargo fetch --locked --manifest-path benchmarks/byte_count/Cargo.toml
python3 benchmarks/byte_count/measure.py --rounds 36 --large-search --json
```

The count workload repeats the same 16 targets over 16 MiB plus a 317-byte tail in 256 KiB chunks. It compares the intrinsic, a scalar Heme loop, a Rust iterator and Rust `memchr`. The optional `--large-lines` case generates a 16 million row CSV. Use `--large-search` to also compare `hgrep` with `rg` on that file. Both search commands must return identical output on every run. Add `--before-hwc /path/to/old/hwc --before-hgrep /path/to/old/hgrep` to compare earlier builds. When running from the binary preview, omit the first command and pass `--heme ./bin/heme` to the script.

## Measurements on Apple M4

These are medians of 36 runs on macOS arm64, with one warm-up per command and a rotating run order. Rust used a release build with thin LTO and `-C target-cpu=native`. The previous Heme tools used the compiler and tool sources at `2766e8c`. See the [raw timings, hashes and tool versions](benchmarks/macos-arm64/byte-count.json).

| Workload | Checked Heme | Comparison on the same input |
| --- | ---: | --- |
| Count 16 target bytes | 7.49 ms | Rust `memchr` 2.8.4 took 8.97 ms, scalar Heme 21.19 ms and Rust's iterator 39.11 ms |
| Count lines from redirected input | 3.80 ms | Previous `hwc -l` took 3.88 ms |
| Count lines in a 297,461,423-byte CSV | 23.33 ms | Previous `hwc -l` took 24.98 ms and macOS `wc -l` took 248.51 ms |
| Count CSV lines containing `,123,` | 14.29 ms | Previous `hgrep -Fc` took 16.49 ms and ripgrep 15.2.0 took 44.39 ms |
| Print the same matches with line numbers | 15.69 ms | Previous `hgrep -Fn` took 21.20 ms and ripgrep took 51.68 ms |

Peak resident memory for the CSV fell from 285.14 MiB to 1.72 MiB when `hwc -l` switched from mapping the file to reading bounded chunks. This is the median of three separate measurements per command using `wait4`. Resident memory includes mapped file pages. These results describe this machine and these workloads.

The CSV search is a sparse literal match in one large file. The commands use their default worker counts, so the comparison includes the effect of how each tool parallelizes a single file. Use `python3 scripts/bench_cli_tools.py --without-blood --only hgrep --rounds 7` to measure recursive search separately on a local Cargo source tree.
