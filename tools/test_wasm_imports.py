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
COMPONENT_HEADER = b"\0asm\x0d\0\x01\0"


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


def component(*sections):
    return COMPONENT_HEADER + b"".join(sections)


def component_import_section(count):
    return section(wasm_imports.COMPONENT_IMPORT_SECTION, uleb(count))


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


class TestAllowEntry(unittest.TestCase):
    def test_splits_a_plain_module(self):
        self.assertEqual(wasm_imports.allow_entry("env.abort"), ("env", "abort"))

    def test_splits_on_the_last_dot_for_a_versioned_module(self):
        self.assertEqual(
            wasm_imports.allow_entry("ferrocad:addon-pilot/document@0.1.0.call"),
            ("ferrocad:addon-pilot/document@0.1.0", "call"),
        )

    def test_rejects_a_missing_field(self):
        with self.assertRaises(ValueError):
            wasm_imports.allow_entry("env")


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

    def test_component_internal_resource_intrinsics_pass(self):
        imports = [
            ("[export]acme:thing/api@1.2.3", "[resource-new]shape"),
            ("[export]acme:thing/api@1.2.3", "[resource-drop]shape"),
        ]
        self.assertEqual(
            wasm_imports.check(
                imports, [], set(), [], allow_component_internal=True
            ),
            [],
        )

    def test_component_internal_does_not_allow_a_normal_export_import(self):
        problems = wasm_imports.check(
            [("[export]acme:thing/api@1.2.3", "call")],
            [],
            set(),
            [],
            allow_component_internal=True,
        )
        self.assertEqual(len(problems), 1)
        self.assertIn("host-facing", problems[0])

    def test_component_internal_requires_the_export_prefix(self):
        problems = wasm_imports.check(
            [("env", "[resource-new]shape")],
            [],
            set(),
            [],
            allow_component_internal=True,
        )
        self.assertEqual(len(problems), 1)

    def test_component_internal_is_off_by_default(self):
        problems = wasm_imports.check(
            [("[export]acme:thing/api@1.2.3", "[resource-new]shape")],
            [],
            set(),
            [],
        )
        self.assertEqual(len(problems), 1)


class TestComponent(unittest.TestCase):
    def test_component_scope_is_empty(self):
        self.assertEqual(
            wasm_imports.component_import_count(component(component_import_section(0))), 0
        )

    def test_component_scope_counts_imports(self):
        self.assertEqual(
            wasm_imports.component_import_count(component(component_import_section(1))), 1
        )

    def test_missing_component_import_section_is_zero(self):
        self.assertEqual(wasm_imports.component_import_count(component()), 0)

    def test_a_core_module_is_not_a_component(self):
        with self.assertRaises(wasm_imports.WasmError):
            wasm_imports.component_import_count(module())


if __name__ == "__main__":
    unittest.main()
