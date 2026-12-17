"""Validate the five Mac benchmark datasets and prepare offline table rows."""
import csv
import json
from pathlib import Path
import shlex
import shutil

from render_benchmarks import (CASES, PROGRAMS, archived_blood_rows, high_spread, median, validate_cli,
                               validate_platform, validate_runner, validate_search)


OUTPUT_CHECKS = {
    "exact": "The output matched byte for byte.",
    "exact counts and path, ignore column padding":
        "Counts and paths matched after ignoring column padding.",
    "sorted LF records": "The output lines matched after sorting.",
    "sorted NUL records": "The NUL-separated paths matched after sorting.",
    "exact count and exit status": "Both the match count and the exit status agreed.",
}


def metric(title, samples, reported, rounds):
    return {"title": title, "ms": median(samples, rounds, reported),
            "variable": high_spread(samples), "runs": samples}


def row(key, label, note, primary, metrics, tag=""):
    if primary not in metrics or len(metrics) < 2:
        raise ValueError(f"missing comparison for {key}")
    return {"key": key, "label": label, "tag": tag, "note": note,
            "primary": primary, "metrics": metrics}


def fixture(name, details):
    if "entries" in details:
        kind = "Cargo registry" if name == "$CARGO" else "Generated tree"
        return f"{kind} with {details['entries']:,} entries"
    return f"{details['file']} with {details['lines']:,} lines and {details['bytes']:,} bytes"


def commands(data, search=False):
    if not search:
        validate_cli(data)
    for case in data["cases"]:
        name = case["case"]
        if search:
            key = f"{case['kind']}-{name}"
            label = name
            tag = case["kind"].capitalize()
            tool = "hgrep"
            inputs = f"{data['paths']['records']:,} paths in a single file"
        else:
            key, label = name, CASES[name]
            if name == "hfd-cargo-pattern" and case["output_bytes"] == 0:
                label = "Regex, no matches"
            tag = tool = name.split("-")[0]
            inputs = ", ".join(fixture(a, data["fixtures"][a]) for a in case["args"][tool]
                               if a in data["fixtures"])
        metrics = {}
        for program, stats in case["tools"].items():
            args = [arg if arg.startswith("$") else shlex.quote(arg) for arg in case["args"][program]]
            metrics[program] = metric(" ".join([program, *args]), stats["runs"],
                                      stats["median_ms"], data["rounds"])
        check = OUTPUT_CHECKS.get(case["comparison"])
        if not check:
            raise ValueError(f"unknown output check for {key}")
        note = f"{inputs}. {check}"
        yield row(key, label, note, tool, metrics, tag)


def programs(data):
    if set(data["workloads"]) != set(PROGRAMS):
        raise ValueError("incomplete native suite")
    for key, label in PROGRAMS.items():
        case = data["workloads"][key]
        metrics = {}
        for name, stats in case["targets"].items():
            if name.startswith("Heme LLVM") or name.split()[0] in {"C", "C++", "Rust"}:
                metrics[name.split()[0]] = metric(name, stats["runs_ms"], stats["median_ms"],
                                                   data["env"]["rounds"])
        if set(metrics) != {"Heme", "C", "C++", "Rust"}:
            raise ValueError(f"missing native comparator for {key}")
        arg = "No argument" if case["arg"] is None else f"Input {int(case['arg']):,}"
        yield row(key, label, f"{arg}. Expected exit code {case['exit_code']}.",
                  "Heme", metrics)


def scaling(data):
    from bench_scaling import INPUTS, reference
    for program, inputs in INPUTS.items():
        cases = data["workloads"][program]
        if [c["arg"] for c in cases] != inputs:
            raise ValueError(f"unexpected inputs for {program}")
        for case in cases:
            n = case["arg"]
            if case["exit_code"] != reference(program, n):
                raise ValueError(f"unexpected result for {program} at {n}")
            metrics = {}
            for name, stats in case["targets"].items():
                short = {"Heme LLVM": "Heme", "C memoized": "C memo"}.get(name, name)
                metrics[short] = metric(name, stats["runs_ms"], stats["median_ms"], data["rounds"])
            required = {"Heme", "C", "C++", "Rust"}
            if program == "fib_argv":
                required.add("C memo")
            if set(metrics) != required:
                raise ValueError(f"missing scaling comparator for {program}")
            yield row(f"{program}-{n}", f"{PROGRAMS[program]} · {n:,}",
                      f"Input {n:,}. Expected exit code {case['exit_code']}.", "Heme", metrics)


def launches(data):
    validate_runner(data)
    for case in data["cases"]:
        path = case["source"]
        metrics = {}
        for mode in ("cached", "rebuild"):
            command = ["heme", "run", path, "--backend", "llvm"]
            if mode == "rebuild":
                command.append("--no-cache")
            title = shlex.join(command + ["--", *case["args"]])
            metrics[mode] = metric(title, case["runs_ms"][mode], case["median_ms"][mode],
                                   data["rounds"])
        note = f"The first build with an empty cache took {case['empty_cache_ms']:,.2f} ms."
        yield row(path, Path(path).name, note, "cached", metrics)


def attach_recheck(original, rows, followup):
    """Keep follow-up runs separate from the original rankings."""
    if any(original[k] != followup[k] for k in ("compiler_sha256", "machine", "method", "baselines")):
        raise ValueError("CLI follow-up used a different environment")
    cases = {c["case"]: c for c in original["cases"]}
    pending = {}
    for item in rows:
        tools = item["metrics"]
        a = item["primary"]
        b = min((t for t in tools if t != a), key=lambda t: tools[t]["ms"])
        if tools[a]["variable"] or tools[b]["variable"]:
            pending[item["key"]] = item
    if sorted(pending) != sorted(c["case"] for c in followup["cases"]):
        raise ValueError("expected one follow-up for every high-spread CLI case")
    for case in followup["cases"]:
        name = case["case"]
        prior = cases[name]
        if any(prior[k] != case[k] for k in ("args", "comparison", "output_sha256", "output_bytes")):
            raise ValueError(f"CLI follow-up changed the command or output of {name}")
        if (set(case["tools"]) != set(prior["tools"])
                or any(original["executables"][t] != followup["executables"][t] for t in case["tools"])):
            raise ValueError(f"CLI follow-up changed the executables for {name}")
        for args in case["args"].values():
            for arg in args:
                if arg in original["fixtures"] and original["fixtures"][arg] != followup["fixtures"].get(arg):
                    raise ValueError(f"CLI follow-up changed the input for {name}")
        pending[name]["followup"] = {
            t: metric(t, stats["runs"], stats["median_ms"], followup["rounds"])
            for t, stats in case["tools"].items()
        }


def export_reports(folder, assets):
    parsers = {"cli": commands, "regex": lambda data: commands(data, search=True),
               "compiler": programs, "scaling": scaling, "runner": launches}
    raw = {key: json.loads((folder / f"{key}.json").read_text(encoding="utf-8"))
           for key in parsers}
    machine = raw["cli"]["machine"]
    validate_platform(raw, machine)
    validate_search(raw["regex"], machine)
    if machine["os"] != "Darwin" or machine["architecture"] != "arm64":
        raise ValueError("expected matching Apple Silicon reports")
    reports = {}
    for key, parse in parsers.items():
        source = raw[key]
        rounds = source.get("env", source)["rounds"]
        rows = list(parse(source))
        if not rows or len({r["key"] for r in rows}) != len(rows):
            raise ValueError(f"empty or duplicate cases in {key}")
        reports[key] = {"rounds": rounds, "rows": rows}
        shutil.copyfile(folder / f"{key}.json", assets / f"{key}.json")
        with (assets / f"{key}.csv").open("w", newline="", encoding="utf-8") as f:
            writer = csv.writer(f)
            writer.writerow(["case", "tool", "median_ms", "high_spread"] +
                            [f"run_{n+1}_ms" for n in range(rounds)])
            for r in rows:
                for name, m in r["metrics"].items():
                    writer.writerow([r["key"], name, m["ms"], m["variable"], *m["runs"]])
    followup = folder / "cli-recheck.json"
    if followup.is_file():
        attach_recheck(raw["cli"], reports["cli"]["rows"],
                       json.loads(followup.read_text(encoding="utf-8")))
        shutil.copyfile(followup, assets / followup.name)
    return {"machine": machine, "sha256": raw["cli"]["compiler_sha256"], "suites": reports}


def memory_rows(reads, walks):
    for data in (reads, walks):
        if (data["os"], data["machine"]) != ("Darwin", "arm64"):
            raise ValueError("expected Apple Silicon memory samples")
    before, after = "previous", "current"
    def retained(name):
        result = reads["results"][name]
        return median([r["peak_mib"] for r in result["runs"]], 9, result["medians"]["peak_mib"])
    yield "Retain 4,096 short reads", retained(before), retained(after)
    if [c["roots"] for c in walks["cases"]] != [1, 200, 1000] or walks["rounds"] != 5:
        raise ValueError("expected five runs at each root count")
    for case in walks["cases"]:
        count = case["roots"]
        values = [median(case["peak_mib"][name], walks["rounds"], case["median_mib"][name])
                  for name in (before, after)]
        yield f"hfd · {count:,} {'root' if count == 1 else 'roots'}", *values


def export_supplements(folder, assets):
    inputs = [folder / f"{key}.json" for key in ("retained-reads", "multi-root")]
    memory = list(memory_rows(*(json.loads(p.read_text(encoding="utf-8")) for p in inputs)))
    for path in inputs:
        shutil.copyfile(path, assets / path.name)
    archive = archived_blood_rows()
    with (assets / "blood-linux-archive.csv").open("w", newline="", encoding="utf-8") as f:
        writer = csv.writer(f)
        writer.writerow(["revision", "platform", "case", "heme_tool", "heme_ms", "blood_tool", "blood_ms"])
        for item in archive:
            writer.writerow(["a114abc", "Linux x86-64 VM", item.label, item.name,
                             item.times["Heme"], item.reference, item.times[item.reference]])
    return memory, archive
