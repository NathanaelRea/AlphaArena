"""Source checkout entry points for the native AlphaArena programs."""

import argparse
import os
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[2]
RELEASE = ROOT / "target/release"
LIB = RELEASE / "libaa_io.a"
TOOLS = {
    f"{game}-{name}": ROOT / f"games/{game}/tools/{name}.mojo"
    for game in ("deckbuilder", "hextrade", "solitaire")
    for name in ("balance", "bench")
}
TOOLS["solitaire-search-report"] = ROOT / "games/solitaire/tools/search.mojo"
TESTS = {f"test-{p.stem}": p for p in sorted((ROOT / "tests").glob("*.mojo"))}
GPU_TESTS = ("test-bf16", "test-gpu_embed", "test-gpu_optimizer", "test-gpu_value")
SOURCES = {
    **TOOLS,
    **TESTS,
    "alphaarena": ROOT / "src/main.mojo",
    "model-speed": ROOT / "benchmarks/speed/model.mojo",
    "gpu-ceiling": ROOT / "benchmarks/speed/gpu_ceiling.mojo",
}


def run(*args):
    result = subprocess.run(args, cwd=ROOT, check=False)
    if result.returncode < 0:
        print(f"{args[0]} terminated by signal {-result.returncode}", file=sys.stderr)
        raise SystemExit(128 - result.returncode)
    if result.returncode:
        raise SystemExit(result.returncode)


def compile_mojo(name):
    source = SOURCES[name]
    output = ROOT / "target/tests" / source.stem if name in TESTS else RELEASE / name
    inputs = [
        source,
        LIB,
        ROOT / "uv.lock",
        Path(__file__),
        *(ROOT / "src/alphaarena").rglob("*.mojo"),
    ]
    if output.exists() and output.stat().st_mtime_ns >= max(
        p.stat().st_mtime_ns for p in inputs
    ):
        return output
    output.parent.mkdir(parents=True, exist_ok=True)
    print(f"Building {name}…", file=sys.stderr)
    with TemporaryDirectory(dir=output.parent) as directory:
        binary = Path(directory) / name
        run("mojo", "build", "-O3", "-I", "src", "-Xlinker", LIB, source, "-o", binary)
        binary.replace(output)
    return output


def build(names, jobs=1):
    # The example configs use fixed paths relative to the checkout.
    os.environ["PATH"] += os.pathsep + str(ROOT / "tools")
    run(
        "cargo",
        "build",
        "--quiet",
        "--locked",
        "--workspace",
        "--release",
        "--target-dir",
        ROOT / "target",
    )
    with ThreadPoolExecutor(jobs) as pool:
        return list(pool.map(compile_mojo, names))


def main():
    if not os.environ.get("ALPHAARENA_BIN"):
        build(["alphaarena"])
    os.execv(ROOT / "alphaarena", ["alphaarena", *sys.argv[1:]])


def tool():
    name = Path(sys.argv[0]).name
    (binary,) = build([name])
    os.execv(binary, sys.argv)


def tasks():
    parser = argparse.ArgumentParser(
        description="Build and test AlphaArena from source"
    )
    parser.add_argument(
        "-j", "--jobs", type=int, default=1, help="parallel Mojo builds"
    )
    suites = ["test", "test-learning", "test-gpu", "test-openspiel", "test-oracles"]
    parser.add_argument("task", choices=["build", "tools", *suites, *SOURCES])
    args = parser.parse_args()
    if args.jobs < 1:
        parser.error("jobs must be positive")
    task = args.task
    if task in SOURCES:
        build([task])
        return
    names = ["alphaarena"]
    if task in ("tools", "test"):
        names.extend(TOOLS)
    if task == "test":
        names.extend(sorted(TESTS.keys() - set(GPU_TESTS)))
    elif task == "test-gpu":
        names.extend(("test-model", *GPU_TESTS))
    binaries = build(names, args.jobs)
    if task == "test":
        unittest = (sys.executable, "-m", "unittest")
        run(*unittest, "discover", "-s", "tests")
        run(*unittest, "optimizer.test_budget")
        run(*unittest, "discover", "-s", "benchmarks/league_history/tests", "-t", ".")
        run(*unittest, "discover", "-s", "benchmarks/transfer/tests")
        run(
            *unittest,
            "benchmarks.audit.test_audit",
            "benchmarks.speed.test_stalls",
            "benchmarks.speed.test_sts2_harness",
            "benchmarks.speed.test_sts2_adapter",
            "benchmarks.ladder.test_ladder",
            "benchmarks.ladder.test_curve",
            "benchmarks.ladder.test_replicas",
            "benchmarks.matchups.test_matchups",
            "benchmarks.rules.test_rules",
            "benchmarks.rules.test_oracle",
            "benchmarks.hexleague.test_hexleague",
            "benchmarks.mixture.test_mixture",
            "games.commitment.test_audit",
            "benchmarks.iteration.test_iteration",
            "benchmarks.scaling.test_scaling",
        )
        run("cargo", "test", "--locked", "--workspace")
        run("cargo", "test", "--locked", "--manifest-path", "benchmarks/balance/Cargo.toml")
        for name, binary in zip(names, binaries):
            if name in TESTS:
                run(binary)
        for script in ("cli", "teacher", "tools", "overlap"):
            run("bash", f"tests/{script}.sh")
    elif task == "test-gpu":
        run("./alphaarena", "check-gpu", "--quick")
        run("target/tests/model", "--gpu")
        for name in GPU_TESTS:
            run(ROOT / "target/tests" / TESTS[name].stem)
        run("bash", "tests/device_timing.sh")
    elif task == "test-learning":
        run("bash", "tests/learning.sh")
    elif task == "test-oracles":
        run("bash", "benchmarks/oracles/test.sh")
    elif task == "test-openspiel":
        run(
            "games/openspiel/run",
            "-m",
            "unittest",
            "discover",
            "-s",
            "games/openspiel/tests",
        )
