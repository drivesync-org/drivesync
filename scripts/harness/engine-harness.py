#!/usr/bin/env python3
"""Select native libtest suites; compile once before starting any child processes."""
import argparse
import json
import math
import os
import signal
import tempfile
import datetime
import pathlib
import re
import subprocess
import sys
import time

PREFIX = "connection::harness::"
ROOT = pathlib.Path(__file__).resolve().parents[2]


def diagnostic_log(kind):
    directory = ROOT / "_build/harness-logs"
    directory.mkdir(parents=True, exist_ok=True)
    return directory / f"{kind}-{os.getpid()}-{time.monotonic_ns()}.log"


REGRESSIONS = {
    "F4": "gated_parent_change_during_creation_retires_obsolete_work_suite_regular",
}


def listing(binary, *flags):
    status, output, forced, _ = supervise([binary, PREFIX, "--list", *flags], 60, diagnostic_log("inventory"))
    if status or forced or "Harness infrastructure:" in output:
        raise RuntimeError(f"Native inventory failed (status={status}, timeout={forced}): {output}")
    return {line.removesuffix(": test") for line in output.splitlines() if line.endswith(": test")}


def inventory(binary):
    all_tests = listing(binary)
    ignored = listing(binary, "--ignored")
    regressions = {PREFIX + "scenarios::known_issues::" + name for name in REGRESSIONS.values()}
    regular = {name for name in all_tests if name.endswith("_suite_regular")}
    extended = {name for name in all_tests if name.endswith("_suite_extended")}
    if ignored or all_tests != regular | extended or regular & extended:
        raise RuntimeError(f"Invalid classification: unclassified={all_tests - regular - extended}, ignored={ignored}")
    if not regular or not extended or not regressions <= regular:
        raise RuntimeError("Empty or incomplete suite")
    return {"regular": regular, "extended": extended, "complete": regular | extended, "known": ignored, "regressions": regressions}


def shell_status(returncode):
    """Preserve native statuses and conventional shell status for signal termination."""
    return 128 - returncode if returncode < 0 else returncode


def outcome_for(returncode, valid, output):
    if not valid or returncode not in (0, 101):
        return "infrastructure_failure"
    if any(marker in output for marker in (
        "Harness infrastructure:", "child spawn failed", "test executable path",
        "read child output", "isolated scenario spawn failed", "parallel trash scenario starts",
        "cannot inspect subprocess", "subprocess exceeded global limit",
        "subprocess did not successfully execute exactly one requested test",
    )):
        return "infrastructure_failure"
    return "passed" if returncode == 0 else "failed"


def execution_limit(count, threads):
    """Allow every native scheduling wave its full scenario and shutdown budget."""
    return math.ceil(count / threads) * 610 + 60


def active_group_members(group):
    members = []
    for path in pathlib.Path("/proc").glob("[0-9]*/stat"):
        try:
            record = path.read_text()
            fields = record[record.rfind(")") + 2:].split()
            if int(fields[2]) == group and fields[0] != "Z":
                members.append(int(path.parent.name))
        except (OSError, ValueError):
            continue
    return members


def descendant_identities(parent, owned):
    """Track private child groups too; PID start times prevent signalling a reused PID."""
    records = {}
    for path in pathlib.Path("/proc").glob("[0-9]*/stat"):
        try:
            data = path.read_text()
            fields = data[data.rfind(")") + 2:].split()
            records[int(path.parent.name)] = (int(fields[1]), fields[19], fields[0])
        except (OSError, ValueError, IndexError):
            continue
    live = {pid for pid, stamp in owned.items() if pid in records and records[pid][1] == stamp}
    live.add(parent)
    while True:
        expanded = live | {pid for pid, (ppid, _, _) in records.items() if ppid in live}
        if expanded == live:
            break
        live = expanded
    for pid in live - {parent}:
        if pid in records:
            owned[pid] = records[pid][1]
    return [pid for pid in live - {parent} if pid in records and records[pid][2] != "Z"]


def supervise(command, seconds, log_path=None, *, cwd=None, capture_stderr=True):
    """Stream output to disk and bound only this invocation's process group."""
    started = time.monotonic()
    forced = False
    with (open(log_path, "w+") if log_path else tempfile.TemporaryFile(mode="w+")) as log:
        child = subprocess.Popen(command, stdout=log,
                                 stderr=subprocess.STDOUT if capture_stderr else None,
                                 cwd=cwd, start_new_session=True)
        owned = {}
        try:
            while True:
                descendant_identities(child.pid, owned)
                remaining = started + seconds - time.monotonic()
                if remaining <= 0:
                    forced = True
                    break
                try:
                    child.wait(timeout=min(0.05, remaining))
                    break
                except subprocess.TimeoutExpired:
                    continue
        finally:
            descendants = descendant_identities(child.pid, owned)
            residual = (active_group_members(child.pid) + descendants) if child.poll() is not None else []
            if forced:
                log.write("\nHarness supervision: external deadline expired; terminating invocation group\n")
            elif residual:
                log.write(f"\nHarness infrastructure: residual process group forcibly terminated: {residual}\n")
            elif sys.exc_info()[0] is not None:
                log.write("\nHarness supervision: interrupted; terminating invocation group\n")
            log.flush()
            # Also retire descendants left behind by a normally exited parent.
            for pid in descendants:
                try:
                    os.kill(pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
            try:
                os.killpg(child.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                child.wait(timeout=2)
            except subprocess.TimeoutExpired:
                pass
            for pid in descendant_identities(child.pid, owned):
                try:
                    os.kill(pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
            try:
                os.killpg(child.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            child.wait()
        log.flush()
        log.seek(0)
        output = log.read()
    return child.returncode, output, forced, time.monotonic() - started


def compile_binary(root):
    """Compilation and discovery are supervised before any scenario is started."""
    status, output, forced, seconds = supervise(
        ["cargo", "test", "-p", "drivesync-engine", "--lib", "--offline", "--no-run", "--message-format=json"],
        610, diagnostic_log("build"), cwd=root, capture_stderr=False)
    if status or forced or "Harness infrastructure:" in output:
        print(output, end="", file=sys.stderr)
        return 124 if forced else (shell_status(status) or 2), None, seconds
    try:
        records = [json.loads(line) for line in output.splitlines()]
    except ValueError as error:
        raise RuntimeError("Invalid Cargo artifact stream; inspect the retained build log") from error
    binaries = [record["executable"] for record in records
                if record.get("reason") == "compiler-artifact" and record.get("executable")
                and record["target"]["name"] == "drivesync_engine"]
    if len(binaries) != 1:
        raise RuntimeError(f"Expected one Engine test executable, got {binaries}")
    return 0, binaries[0], seconds


class RunInterrupted(Exception):
    """A termination signal received by the wrapper."""


def main():
    def interrupt(signum, _frame):
        raise RunInterrupted(signum)
    signal.signal(signal.SIGTERM, interrupt)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["list", "regular", "extended", "complete", "known", "scenario"])
    parser.add_argument("selection", nargs="?", help="Named regression (" + ", ".join(REGRESSIONS) + ") for known; exact name or unique substring for scenario")
    parser.add_argument("--threads", type=int, default=8)
    parser.add_argument("--measure-individual", action="store_true", help="Run selected tests separately for preliminary timing")
    parser.add_argument("--output", type=pathlib.Path, help="Write timing/result JSON and per-invocation native output")
    args = parser.parse_args()
    if args.threads < 1 or (args.selection and args.mode not in {"known", "scenario"}):
        parser.error("Invalid selection or thread count")
    root = pathlib.Path(__file__).resolve().parents[2]
    status, binary, build_seconds = compile_binary(root)
    if status:
        return status
    suites = inventory(binary)
    if args.mode == "list":
        for suite in ["regular", "extended", "known"]:
            print(f"{suite}: {len(suites[suite])}")
            print("\n".join(sorted(suites[suite])))
        return 0
    if args.mode == "scenario":
        if not args.selection:
            parser.error("scenario requires a selection")
        selected = {name for name in suites["complete"] if args.selection in name}
        if len(selected) != 1:
            parser.error(f"Selection must match exactly one non-ignored test, got {len(selected)}")
    else:
        selected = suites["regressions"] if args.mode == "known" else suites[args.mode]
        if args.selection:
            if args.selection not in REGRESSIONS:
                parser.error("known selection must be " + ", ".join(REGRESSIONS))
            selected = {name for name in selected if name.endswith("::" + REGRESSIONS[args.selection])}
    if not selected:
        raise RuntimeError("Refusing a zero-test execution")
    # Native libtest remains responsible for scheduling scenarios.
    if args.mode == "known":
        groups = [[name] for issue in REGRESSIONS.values() for name in selected if name.endswith("::" + issue)]
    else:
        groups = [[name] for name in sorted(selected)] if args.measure_individual else [sorted(selected)]
    results = []
    exit_code = 0
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
    for index, names in enumerate(groups):
        command = [binary, *names, "--exact", f"--test-threads={args.threads}"]
        limit = execution_limit(len(names), args.threads)
        timestamp = datetime.datetime.now(datetime.timezone.utc).isoformat()
        returncode, output, forced, seconds = supervise(
            command, limit, args.output.with_suffix(f".{index}.log") if args.output else diagnostic_log("native"))
        print(output, end="", flush=True)
        counts = re.findall(r"test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored", output)
        valid = len(counts) == 1 and sum(map(int, counts[0][:2])) == len(names) and counts[0][2] == "0"
        outcome = outcome_for(returncode, valid, output)
        if forced:
            outcome = "external_timeout"
        if forced or returncode or not valid or outcome == "infrastructure_failure":
            exit_code = 124 if forced else (shell_status(returncode) or (2 if outcome == "infrastructure_failure" else 1))
        result = {"tests": names, "seconds": round(seconds, 3), "returncode": returncode, "outcome": outcome, "external_timeout": forced, "limit_seconds": limit,
                  "forced_descendant_cleanup": "residual process group forcibly terminated" in output,
                  "started_utc": timestamp, "counts": list(map(int, counts[0])) if valid else None}
        if args.mode == "known":
            result["issue"] = next(issue for issue, name in REGRESSIONS.items() if names[0].endswith("::" + name))
            result["resolved_regression"] = True
        results.append(result)
        print(json.dumps(result), flush=True)
        if args.output:
            temporary = args.output.with_suffix(".tmp")
            temporary.write_text(json.dumps({"binary": binary, "build_seconds": round(build_seconds, 3), "threads": args.threads, "results": results}, indent=2) + "\n")
            temporary.replace(args.output)
    return exit_code


if __name__ == "__main__":
    try:
        sys.exit(main())
    except RunInterrupted as error:
        print("Harness suite terminated by signal; owned process group terminated; native logs preserved", file=sys.stderr)
        sys.exit(128 + error.args[0])
    except KeyboardInterrupt:
        print("Harness suite interrupted; owned process group terminated; native logs preserved", file=sys.stderr)
        sys.exit(130)
    except (OSError, RuntimeError, subprocess.CalledProcessError) as error:
        print(f"Harness suite infrastructure failure: {error}", file=sys.stderr)
        sys.exit(2)
