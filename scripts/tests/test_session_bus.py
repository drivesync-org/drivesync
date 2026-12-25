"""Selection rules of the session bus tests; none of them is started here."""

import importlib.util
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("session_bus", ROOT / "scripts/tests/check-session-bus.py")
TOOL = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(TOOL)


class SessionBusTests(unittest.TestCase):
    def test_every_marked_test_is_found(self):
        text = "".join(path.read_text() for path in (ROOT / "src").rglob("*.rs"))
        marked = TOOL.marked_tests(ROOT / "src")
        self.assertEqual(len(marked), text.count('"requires an isolated session bus"'))
        self.assertTrue(marked)

    def test_a_marked_test_cannot_be_left_out(self):
        listing = "a::first: test\nb::second: test\n\n2 tests, 0 benchmarks\n"
        self.assertEqual(TOOL.select(["first", "second"], listing), ["a::first", "b::second"])
        for marked in (["first", "third"], []):
            with self.assertRaises(RuntimeError):
                TOOL.select(marked, listing)


if __name__ == "__main__":
    unittest.main()
