#!/usr/bin/env python3
"""Reproducible process-wall-time comparison for recursive fib workloads.

This is a narrow benchmark, not evidence of universal language superiority.
The static-input case is intentionally susceptible to compile-time partial evaluation;
the argv-input case measures the emitted runtime recursion instead.
"""
import os
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
HEME = ROOT / "target" / "debug" / "heme"


def measure(path: Path, rounds: int, args: list[str]) -> float:
    command = [str(path), *args]
    for _ in range(3):
        subprocess.run(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
    times = []
    for _ in range(rounds):
        start = time.perf_counter()
        subprocess.run(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
        times.append((time.perf_counter() - start) * 1000.0)
    return statistics.median(times)


def main() -> None:
    rounds = int(os.environ.get("ROUNDS", "31"))
    n = int(os.environ.get("N", "30"))
    with tempfile.TemporaryDirectory(prefix="heme-systems-bench-") as td:
        tmp = Path(td)
        cases = {}
        for mode in ("static", "argv"):
            heme_src = tmp / f"fib-{mode}.heme"
            c_src = tmp / f"fib-{mode}.c"
            cpp_src = tmp / f"fib-{mode}.cpp"
            rust_src = tmp / f"fib-{mode}.rs"
            if mode == "static":
                heme_main = f"fn main() -> i32 {{ fib({n}) }}"
                c_main = f"int main(void) {{ return fib({n}); }}"
                cpp_main = c_main.replace("int main(void)", "int main()")
                rust_main = f"fn main() {{ std::process::exit(fib({n})); }}"
                extra = ""
            else:
                extra = """
fn parse_i32(s: str) -> i32 {
  let mut i = 0;
  let mut out = 0;
  while i < len(s) {
    out = out * 10 + s[i] - 48;
    i = i + 1;
  }
  out
}
"""
                heme_main = """
fn main() -> i32 with args {
  if arg_count() < 2 { 1 } else { fib(parse_i32(arg(1))) }
}
"""
                c_main = "#include <stdlib.h>\nint main(int argc, char **argv) { return argc < 2 ? 1 : fib(atoi(argv[1])); }"
                cpp_main = "#include <cstdlib>\nint main(int argc, char **argv) { return argc < 2 ? 1 : fib(std::atoi(argv[1])); }"
                rust_main = """
fn main() {
    let n = std::env::args().nth(1).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
    std::process::exit(fib(n));
}
"""
            heme_src.write_text(f"""
fn fib(n: i32) -> i32 {{
  if n < 2 {{ n }} else {{ fib(n - 1) + fib(n - 2) }}
}}
{extra}
{heme_main}
""")
            c_src.write_text(f"static int fib(int n) {{ return n < 2 ? n : fib(n - 1) + fib(n - 2); }}\n{c_main}\n")
            cpp_src.write_text(f"static int fib(int n) {{ return n < 2 ? n : fib(n - 1) + fib(n - 2); }}\n{cpp_main}\n")
            rust_src.write_text(f"""
fn fib(n: i32) -> i32 {{
    if n < 2 {{ n }} else {{ fib(n - 1) + fib(n - 2) }}
}}
{rust_main}
""")
            outputs = {
                "Heme direct ELF": tmp / f"fib-heme-{mode}",
                "Heme LLVM clang -O3": tmp / f"fib-heme-llvm-{mode}",
                "C gcc -O3": tmp / f"fib-c-{mode}",
                "C++ g++ -O3": tmp / f"fib-cpp-{mode}",
                "Rust rustc -O": tmp / f"fib-rust-{mode}",
            }
            subprocess.run([str(HEME), "native", str(heme_src), "-o", str(outputs["Heme direct ELF"])], check=True, stdout=subprocess.DEVNULL)
            subprocess.run([str(HEME), "llvm", str(heme_src), "-o", str(outputs["Heme LLVM clang -O3"])], check=True, stdout=subprocess.DEVNULL)
            subprocess.run(["gcc", "-O3", str(c_src), "-o", str(outputs["C gcc -O3"])], check=True)
            subprocess.run(["g++", "-O3", str(cpp_src), "-o", str(outputs["C++ g++ -O3"])], check=True)
            subprocess.run(["rustc", "-O", str(rust_src), "-o", str(outputs["Rust rustc -O"])], check=True)
            cases[mode] = outputs

        for mode in ("static", "argv"):
            args = [] if mode == "static" else [str(n)]
            print(f"| {mode}-input implementation | median process wall time | binary size |")
            print("|---|---:|---:|")
            for name, path in cases[mode].items():
                median = measure(path, rounds, args)
                size = path.stat().st_size
                print(f"| {name} | {median:.3f} ms | {size} B |")
            print()
        print("Process creation is included. Static input is a compile-time-optimization benchmark; argv input is a runtime-recursion benchmark. Neither is a broad performance proof.")

if __name__ == "__main__":
    main()
