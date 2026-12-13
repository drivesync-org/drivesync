"""Classification must fail closed when the compiled native inventory changes."""
import importlib.util
import pathlib
import tempfile
import sys
import subprocess
import io
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "engine_harness", pathlib.Path(__file__).parents[1] / "harness/engine-harness.py"
)
harness = importlib.util.module_from_spec(spec)
spec.loader.exec_module(harness)


class InventoryTests(unittest.TestCase):
    def setUp(self):
        self.regular = harness.PREFIX + "fixture_suite_regular"
        self.extended = harness.PREFIX + "fixture_suite_extended"
        self.regression = harness.PREFIX + "scenarios::known_issues::" + harness.REGRESSIONS["F4"]
        self.all = {self.regular, self.extended, self.regression}

    def inventory(self, all_tests, ignored):
        with patch.object(harness, "listing", side_effect=[all_tests, ignored]):
            return harness.inventory("unused")

    def test_complete_union_is_disjoint_and_includes_named_regressions(self):
        suites = self.inventory(self.all, set())
        self.assertEqual(suites["complete"], {self.regular, self.extended, self.regression})
        self.assertFalse(suites["regular"] & suites["extended"])

    def test_new_unclassified_test_is_rejected(self):
        with self.assertRaises(RuntimeError):
            self.inventory(self.all | {harness.PREFIX + "new_test"}, set())

    def test_accidentally_ignored_regular_test_is_rejected(self):
        with self.assertRaises(RuntimeError):
            self.inventory(self.all, {self.regular})

    def test_missing_named_regression_is_rejected(self):
        with self.assertRaises(RuntimeError):
            self.inventory(self.all - {self.regression}, set())

    def test_ignored_named_regression_is_rejected(self):
        with self.assertRaises(RuntimeError):
            self.inventory(self.all, {self.regression})

    def test_empty_native_listing_is_rejected(self):
        with self.assertRaises(RuntimeError):
            self.inventory(set(), set())


class OutcomeTests(unittest.TestCase):
    def test_native_failure_status_is_preserved(self):
        self.assertEqual(harness.shell_status(101), 101)

    def test_signal_termination_uses_shell_convention(self):
        self.assertEqual(harness.shell_status(-9), 137)
        self.assertEqual(harness.outcome_for(-9, False, ""), "infrastructure_failure")

    def test_regular_success_is_preserved(self):
        self.assertEqual(harness.outcome_for(0, True, ""), "passed")

    def test_invalid_completion_is_infrastructure_failure(self):
        self.assertEqual(harness.outcome_for(0, False, "running 0 tests"), "infrastructure_failure")

    def test_spawn_failure_is_infrastructure_failure(self):
        self.assertEqual(harness.outcome_for(101, True, "child spawn failed"), "infrastructure_failure")

    def test_actual_native_supervisor_errors_are_infrastructure_failures(self):
        for message in (
            "isolated scenario spawn failed", "parallel trash scenario starts",
            "read child output", "cannot inspect subprocess", "subprocess exceeded global limit",
            "subprocess did not successfully execute exactly one requested test",
        ):
            with self.subTest(message=message):
                self.assertEqual(harness.outcome_for(101, True, message), "infrastructure_failure")

    def test_regular_failure_remains_a_failure(self):
        self.assertEqual(harness.outcome_for(101, True, "assertion failed"), "failed")


class CompilationTests(unittest.TestCase):
    def test_build_timeout_prevents_native_execution(self):
        with patch.object(harness, "supervise", return_value=(-9, "partial build", True, 1.0)), \
                patch.object(sys, "stderr", io.StringIO()):
            status, binary, _ = harness.compile_binary("/unused")
        self.assertEqual(status, 124)
        self.assertIsNone(binary)

    def test_duplicate_artifacts_are_rejected(self):
        record = harness.json.dumps({"reason": "compiler-artifact", "executable": "/unused",
                                     "target": {"name": "drivesync_engine"}})
        with patch.object(harness, "supervise", return_value=(0, record + "\n" + record, False, 0.1)):
            with self.assertRaises(RuntimeError):
                harness.compile_binary("/unused")


class SupervisionTests(unittest.TestCase):
    def test_external_timeout_is_explicit_in_json_and_shell_status(self):
        with tempfile.TemporaryDirectory() as directory:
            target = pathlib.Path(directory) / "result.json"

            with patch.object(sys, "argv", ["engine-harness", "regular", "--output", str(target)]), \
                 patch.object(harness, "compile_binary", return_value=(0, "/unused", 0.1)), \
                 patch.object(harness, "inventory", return_value={"regular": {"fixture"}}), \
                 patch.object(harness, "supervise", return_value=(-9, "partial output", True, 1.0)), \
                 patch.object(sys, "stdout", io.StringIO()):
                self.assertEqual(harness.main(), 124)
            result = harness.json.loads(target.read_text())["results"][0]
            self.assertEqual(result["outcome"], "external_timeout")
            self.assertTrue(result["external_timeout"])
            self.assertIsNone(result["counts"])

    def test_resolved_selection_runs_without_ignore_and_preserves_success(self):
        name = harness.PREFIX + "scenarios::known_issues::" + harness.REGRESSIONS["F4"]

        with patch.object(sys, "argv", ["engine-harness", "known", "F4"]), \
             patch.object(harness, "compile_binary", return_value=(0, "/unused", 0.1)), \
             patch.object(harness, "inventory", return_value={"known": set(), "regressions": {name}}), \
             patch.object(harness, "supervise", return_value=(0, "test result: ok. 1 passed; 0 failed; 0 ignored", False, 1.0)) as run, \
             patch.object(sys, "stdout", io.StringIO()):
            self.assertEqual(harness.main(), 0)
            self.assertNotIn("--ignored", run.call_args.args[0])

    def test_budget_respects_native_waves(self):
        self.assertEqual(harness.execution_limit(96, 8), 7380)
        self.assertEqual(harness.execution_limit(1, 8), 670)

    def test_native_status_and_incremental_log(self):
        with tempfile.TemporaryDirectory() as directory:
            log = pathlib.Path(directory) / "native.log"
            status, output, forced, _ = harness.supervise(
                [sys.executable, "-c", "print('evidence', flush=True); raise SystemExit(101)"], 5, log)
            self.assertEqual(status, 101)
            self.assertEqual(log.read_text(), output)
            self.assertIn("evidence", output)
            self.assertFalse(forced)

    def test_successful_parent_cannot_hide_live_descendants(self):
        status, output, forced, _ = harness.supervise(
            [sys.executable, "-c", "import subprocess; subprocess.Popen(['sleep','30'])"], 5)
        self.assertEqual(status, 0)
        self.assertFalse(forced)
        self.assertIn("residual process group forcibly terminated", output)
        self.assertEqual(harness.outcome_for(status, True, output), "infrastructure_failure")

    def test_unrelated_process_survives_timeout(self):
        unrelated = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"])
        try:
            _, _, forced, _ = harness.supervise(
                [sys.executable, "-c", "import time; time.sleep(30)"], 0.1)
            self.assertTrue(forced)
            self.assertIsNone(unrelated.poll())
        finally:
            unrelated.terminate()
            unrelated.wait()

    def test_term_resistant_child_is_killed(self):
        status, output, forced, elapsed = harness.supervise(
            [sys.executable, "-c", "import signal,time; signal.signal(signal.SIGTERM,signal.SIG_IGN); print('ready',flush=True); time.sleep(30)"], 0.3)
        self.assertTrue(forced)
        self.assertEqual(status, -9)
        self.assertIn("ready", output)
        self.assertLess(elapsed, 5)

    def test_timeout_kills_descendant_in_its_own_process_group(self):
        with tempfile.TemporaryDirectory() as directory:
            pidfile = pathlib.Path(directory) / "pid"
            code = ("import subprocess,time,pathlib; "
                    "p=subprocess.Popen(['sleep','60'],process_group=0); "
                    f"pathlib.Path({str(pidfile)!r}).write_text(str(p.pid)); "
                    "print('private group ready',flush=True); time.sleep(60)")
            _, output, forced, _ = harness.supervise([sys.executable, "-c", code], 0.3)
            self.assertTrue(forced)
            self.assertIn("private group ready", output)
            pid = int(pidfile.read_text())
            try:
                state = pathlib.Path(f"/proc/{pid}/stat").read_text().split()[2]
            except FileNotFoundError:
                state = None
            self.assertIn(state, (None, "Z"))

    def test_timeout_preserves_output_and_kills_descendant(self):
        with tempfile.TemporaryDirectory() as directory:
            pidfile = pathlib.Path(directory) / "pid"
            code = ("import subprocess,time,pathlib; "
                    "p=subprocess.Popen(['sleep','60']); "
                    f"pathlib.Path({str(pidfile)!r}).write_text(str(p.pid)); "
                    "print('before timeout',flush=True); time.sleep(60)")
            _, output, forced, elapsed = harness.supervise([sys.executable, "-c", code], 0.3)
            self.assertTrue(forced)
            self.assertIn("before timeout", output)
            self.assertLess(elapsed, 5)
            pid = int(pidfile.read_text())
            status = pathlib.Path(f"/proc/{pid}/stat")
            try:
                state = status.read_text().split()[2]
            except FileNotFoundError:
                state = None  # The child was reaped between termination and observation.
            self.assertIn(state, (None, "Z"))


if __name__ == "__main__":
    unittest.main()
