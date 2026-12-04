#!/usr/bin/env python3
"""Checks which DLL names scripts/ci/check-pe-imports.py rejects.

Usage: test_check_pe_imports.py
"""

import importlib.util
import pathlib
import unittest

path = pathlib.Path(__file__).with_name("check-pe-imports.py")
spec = importlib.util.spec_from_file_location("check_pe_imports", path)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class ForbiddenNames(unittest.TestCase):
    def test_runtime_dlls_are_rejected(self):
        for name in [
            "VCRUNTIME140.dll",
            "vcruntime140_1.dll",
            "MSVCP140.dll",
            "MSVCP140_ATOMIC_WAIT.dll",
            "msvcp140_codecvt_ids.dll",
            "msvcp140d.dll",
            "MSVCR120.dll",
            "VCOMP140.DLL",
            "concrt140.dll",
        ]:
            self.assertTrue(module.FORBIDDEN.match(name), name)

    def test_windows_components_are_accepted(self):
        for name in [
            "KERNEL32.dll",
            "msvcrt.dll",
            "ucrtbase.dll",
            "api-ms-win-crt-runtime-l1-1-0.dll",
            "bcryptprimitives.dll",
            "msvcp_win.dll",
            "WS2_32.dll",
        ]:
            self.assertFalse(module.FORBIDDEN.match(name), name)


if __name__ == "__main__":
    unittest.main()
