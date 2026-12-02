"""Tests for the wasm import/export linter.

The linter has to catch a real import and report a clean module as clean — a gate
that cannot fail is worthless, and one that always fails gets skipped.

Run::

    python3 tools/test_wasm_imports.py
"""

import os
import sys
import unittest

TOOLS = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, TOOLS)

import wasm_imports  # noqa: E402

HEADER = b"\0asm\x01\0\0\0"


def uleb(value):
    out = bytearray()
    while True:
        byte = value & 0x7F
        value >>= 7
        if value:
            out.append(byte | 0x80)
        else:
            out.append(byte)
            return bytes(out)


def name(text):
    raw = text.encode("utf-8")
    return uleb(len(raw)) + raw


def section(section_id, payload):
    return bytes([section_id]) + uleb(len(payload)) + payload


def module(*sections):
    return HEADER + b"".join(sections)


def func_import(module_name, field):
    payload = uleb(1) + name(module_name) + name(field) + b"\x00" + uleb(0)
    return section(wasm_imports.IMPORT_SECTION, payload)


def func_export(export_name):
    payload = uleb(1) + name(export_name) + b"\x00" + uleb(0)
    return section(wasm_imports.EXPORT_SECTION, payload)


class TestParse(unittest.TestCase):
    def test_empty_module_has_nothing(self):
        self.assertEqual(wasm_imports.parse(module()), ([], []))

    def test_finds_a_function_import(self):
        imports, exports = wasm_imports.parse(module(func_import("env", "abort")))
        self.assertEqual(imports, [("env", "abort")])
        self.assertEqual(exports, [])

    def test_finds_exports(self):
        imports, exports = wasm_imports.parse(
            module(func_export("spike_run"), func_export("occt_init"))
        )
        self.assertEqual(imports, [])
        self.assertEqual(exports, ["spike_run", "occt_init"])

    def test_rejects_a_non_wasm_file(self):
        with self.assertRaises(wasm_imports.WasmError):
            wasm_imports.parse(b"not wasm")


class TestCheck(unittest.TestCase):
    def test_zero_imports_passes(self):
        self.assertEqual(wasm_imports.check([], ["spike_run"], set(), ["spike_run"]), [])

    def test_an_import_fails(self):
        problems = wasm_imports.check([("env", "abort")], [], set(), [])
        self.assertEqual(len(problems), 1)
        self.assertIn("env.abort", problems[0])

    def test_an_allowed_import_passes(self):
        problems = wasm_imports.check([("env", "abort")], [], {("env", "abort")}, [])
        self.assertEqual(problems, [])

    def test_a_wasi_import_fails(self):
        problems = wasm_imports.check(
            [("wasi_snapshot_preview1", "fd_write")], [], set(), []
        )
        self.assertEqual(len(problems), 1)
        self.assertIn("wasi_snapshot_preview1.fd_write", problems[0])

    def test_a_missing_export_fails(self):
        problems = wasm_imports.check([], [], set(), ["spike_run"])
        self.assertEqual(len(problems), 1)
        self.assertIn("spike_run", problems[0])


if __name__ == "__main__":
    unittest.main()
