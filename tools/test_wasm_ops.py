"""Tests for the kernel op-registry gate.

The gate has to fail on a real skew and stay quiet on the real tree; a check
that cannot fail is worthless, and one that always fails is ignored. The last
case runs the gate over the repository, so a regression in the four surfaces
fails a test instead of reaching a release.

Run::

    python3 tools/test_wasm_ops.py
"""

import os
import sys
import unittest

TOOLS = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, TOOLS)

import wasm_ops  # noqa: E402


REGISTRY = """
op_registry! {
    /// doc
    Ping => "ping", Internal, Empty => Version;
    /// doc
    MakeBox => "make_box", Trait, MakeBoxRequest => ShapeId;
}
"""


class TestParse(unittest.TestCase):
    def test_reads_the_registry(self):
        entries = wasm_ops.parse_registry(REGISTRY)
        self.assertEqual([entry.variant for entry in entries], ["Ping", "MakeBox"])
        self.assertEqual(entries[1].name, "make_box")
        self.assertEqual(entries[1].kind, "Trait")
        self.assertEqual(entries[1].request, "MakeBoxRequest")

    def test_pascal(self):
        self.assertEqual(wasm_ops.pascal("from_step_bytes"), "FromStepBytes")
        self.assertEqual(wasm_ops.pascal("make_box"), "MakeBox")


class TestCheck(unittest.TestCase):
    def registry(self):
        return wasm_ops.parse_registry(REGISTRY)

    def chunks(self, body="abi::Op::MakeBox"):
        return {"make_box": f"    fn make_box() {{ {body} }}"}

    def test_lockstep_passes(self):
        problems = wasm_ops.check(
            self.registry(), {"Ping", "MakeBox"}, {"MakeBox"}, self.chunks()
        )
        self.assertEqual(problems, [])

    def test_missing_guest_arm(self):
        problems = wasm_ops.check(
            self.registry(), {"Ping"}, {"MakeBox"}, self.chunks()
        )
        self.assertTrue(
            any("MakeBox" in problem and "guest" in problem for problem in problems),
            problems,
        )

    def test_missing_host_proxy(self):
        problems = wasm_ops.check(self.registry(), {"Ping", "MakeBox"}, set(), {})
        self.assertTrue(
            any("MakeBox" in problem and "host" in problem for problem in problems),
            problems,
        )

    def test_wrong_op_in_method(self):
        problems = wasm_ops.check(
            self.registry(),
            {"Ping", "MakeBox"},
            {"MakeBox"},
            self.chunks("abi::Op::Ping"),
        )
        self.assertTrue(any("wires" in problem for problem in problems), problems)

    def test_baseline_entry_must_be_a_registry_op(self):
        problems = wasm_ops.check(
            self.registry(),
            {"Ping", "MakeBox"},
            {"MakeBox"},
            self.chunks(),
            frozenset({"not_an_op"}),
        )
        self.assertTrue(
            any("BASELINE" in problem and "not a registry op" in problem for problem in problems),
            problems,
        )

    def test_baseline_entry_must_be_trait(self):
        problems = wasm_ops.check(
            self.registry(),
            {"Ping", "MakeBox"},
            {"MakeBox"},
            self.chunks(),
            frozenset({"ping"}),
        )
        self.assertTrue(
            any("BASELINE" in problem and "Internal" in problem for problem in problems),
            problems,
        )

    def test_baseline_accepts_a_real_trait_op(self):
        problems = wasm_ops.check(
            self.registry(),
            {"Ping", "MakeBox"},
            {"MakeBox"},
            self.chunks(),
            frozenset({"make_box"}),
        )
        self.assertEqual(problems, [])


class TestTheRealTree(unittest.TestCase):
    def test_the_surfaces_are_in_lockstep(self):
        registry = wasm_ops.parse_registry(wasm_ops.read(wasm_ops.ABI))
        guest_ops = set(
            wasm_ops.OP_REF.findall(
                wasm_ops.block_after(wasm_ops.read(wasm_ops.GUEST), wasm_ops.GUEST_MARKER)
            )
        )
        host_block = wasm_ops.block_after(
            wasm_ops.read(wasm_ops.HOST), wasm_ops.HOST_MARKER
        )
        host_ops = set(wasm_ops.OP_REF.findall(host_block)) | set(
            wasm_ops.EXCHANGE.findall(host_block)
        )
        chunks = wasm_ops.method_chunks(host_block)
        baseline = wasm_ops.parse_baseline(wasm_ops.read(wasm_ops.KERNEL_TEST))
        self.assertEqual(
            wasm_ops.check(registry, guest_ops, host_ops, chunks, baseline), []
        )


if __name__ == "__main__":
    unittest.main()
