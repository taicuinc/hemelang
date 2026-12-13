#!/usr/bin/env python3
"""Narrow LLVM-backend compute benchmarks with process creation included.

These are reproducible workload measurements, not evidence of universal language
superiority. Inputs come from argv so the sum bound and array length are runtime data.
"""
import os
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
HEME = ROOT / "target" / "debug" / "heme"


def measure(path: Path, rounds: int, n: int) -> float:
    command = [str(path), str(n)]
    for _ in range(2):
        subprocess.run(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
    times = []
    for _ in range(rounds):
        start = time.perf_counter()
        subprocess.run(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
        times.append((time.perf_counter() - start) * 1000.0)
    return statistics.median(times)


def write_sources(tmp: Path) -> None:
    parse_heme = """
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
    (tmp / "sum.heme").write_text(parse_heme + """
fn sum_below(n: i32) -> i32 {
  let mut acc = 0;
  let mut i = 0;
  while i < n {
    acc = acc + i;
    i = i + 1;
  }
  acc
}
fn main() -> i32 with args {
  if arg_count() < 2 { 1 } else { sum_below(parse_i32(arg(1))) }
}
""")
    (tmp / "sum.c").write_text(r"""
#include <stdlib.h>
static unsigned sum_below(unsigned n) { unsigned acc=0; for(unsigned i=0;i<n;i++) acc+=i; return acc; }
int main(int argc,char**argv){return argc<2?1:(int)sum_below((unsigned)atoi(argv[1]));}
""")
    (tmp / "sum.cpp").write_text(r"""
#include <cstdlib>
static unsigned sum_below(unsigned n) { unsigned acc=0; for(unsigned i=0;i<n;i++) acc+=i; return acc; }
int main(int argc,char**argv){return argc<2?1:(int)sum_below((unsigned)std::atoi(argv[1]));}
""")
    (tmp / "sum.rs").write_text(r"""
fn sum_below(n: u32) -> u32 { let mut acc: u32=0; let mut i: u32=0; while i<n { acc=acc.wrapping_add(i); i+=1; } acc }
fn main(){let n=std::env::args().nth(1).and_then(|s|s.parse::<u32>().ok()).unwrap_or(0);std::process::exit(sum_below(n) as i32);}
""")
    (tmp / "array.heme").write_text(parse_heme + """
fn sum(xs: [i32]) -> i32 {
  let mut i = 0;
  let mut acc = 0;
  while i < len(xs) {
    acc = acc + xs[i];
    i = i + 1;
  }
  acc
}
fn main() -> i32 with args {
  if arg_count() < 2 { 1 } else { let xs = array(parse_i32(arg(1)), 1); sum(xs) }
}
""")
    (tmp / "array.c").write_text(r"""
#include <stdlib.h>
int main(int argc,char**argv){if(argc<2)return 1;int n=atoi(argv[1]);int*x=malloc((size_t)n*4);for(int i=0;i<n;i++)x[i]=1;int acc=0;for(int i=0;i<n;i++)acc+=x[i];return acc;}
""")
    (tmp / "array.cpp").write_text(r"""
#include <cstdlib>
int main(int argc,char**argv){if(argc<2)return 1;int n=std::atoi(argv[1]);int*x=(int*)malloc((size_t)n*4);for(int i=0;i<n;i++)x[i]=1;int acc=0;for(int i=0;i<n;i++)acc+=x[i];return acc;}
""")
    (tmp / "array.rs").write_text(r"""
fn main(){let n=std::env::args().nth(1).and_then(|s|s.parse::<usize>().ok()).unwrap_or(0);let x=vec![1i32;n];let acc:i32=x.iter().sum();std::process::exit(acc);}
""")


def compile_case(tmp: Path, case: str) -> dict[str, Path]:
    outputs = {
        "Heme LLVM clang -O3": tmp / f"{case}-heme",
        "C gcc -O3": tmp / f"{case}-c",
        "C++ g++ -O3": tmp / f"{case}-cpp",
        "Rust rustc -O": tmp / f"{case}-rs",
    }
    subprocess.run([str(HEME), "llvm", str(tmp / f"{case}.heme"), "-o", str(outputs["Heme LLVM clang -O3"])], check=True, stdout=subprocess.DEVNULL)
    subprocess.run(["gcc", "-O3", str(tmp / f"{case}.c"), "-o", str(outputs["C gcc -O3"])], check=True)
    subprocess.run(["g++", "-O3", str(tmp / f"{case}.cpp"), "-o", str(outputs["C++ g++ -O3"])], check=True)
    subprocess.run(["rustc", "-O", str(tmp / f"{case}.rs"), "-o", str(outputs["Rust rustc -O"])], check=True)
    return outputs


def main() -> None:
    rounds = int(os.environ.get("ROUNDS", "9"))
    cases = [("sum", 20_000_000), ("array", 3_000_000)]
    with tempfile.TemporaryDirectory(prefix="heme-llvm-compute-") as td:
        tmp = Path(td)
        write_sources(tmp)
        for case, n in cases:
            outputs = compile_case(tmp, case)
            print(f"| {case} implementation | median process wall time | binary size |")
            print("|---|---:|---:|")
            for name, path in outputs.items():
                print(f"| {name} | {measure(path, rounds, n):.3f} ms | {path.stat().st_size} B |")
            print()
        print("Process creation is included. Inputs are runtime argv values. These narrow workloads are not broad performance proofs.")


if __name__ == "__main__":
    main()
