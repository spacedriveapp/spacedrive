#!/usr/bin/env python3
"""Fail when a Windows executable imports a DLL that a clean machine may lack.

The Visual C++ runtime (VCRUNTIME140.dll, MSVCP140.dll and friends) is not part
of Windows. A binary that imports it exits with 0xC0000135 and no message on a
machine without the redistributable, while the CI runner has it installed and
never notices. The shipped binaries link the CRT statically instead; this check
reads each file's import tables (regular and delay-load) and fails on any DLL
from that family.

Usage: check-pe-imports.py FILE.exe [FILE.exe ...]
"""

import re
import struct
import sys

FORBIDDEN = re.compile(
    r"^(vcruntime|msvcp|msvcr|vcomp|concrt|vccorlib|vcamp|mfc)\d+u?d?(_[a-z0-9]+)*\.dll$",
    re.IGNORECASE,
)


def read_cstring(data, offset):
    end = data.index(b"\0", offset)
    return data[offset:end].decode("ascii", "replace")


def imported_dlls(data):
    if data[:2] != b"MZ":
        raise ValueError("not a PE file (no MZ header)")
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe : pe + 4] != b"PE\0\0":
        raise ValueError("not a PE file (no PE signature)")
    coff = pe + 4
    section_count = struct.unpack_from("<H", data, coff + 2)[0]
    optional_size = struct.unpack_from("<H", data, coff + 16)[0]
    optional = coff + 20
    magic = struct.unpack_from("<H", data, optional)[0]
    directories = optional + (112 if magic == 0x20B else 96)

    sections = []
    table = optional + optional_size
    for index in range(section_count):
        header = table + index * 40
        virtual_size, virtual_address, raw_size, raw_pointer = struct.unpack_from(
            "<IIII", data, header + 8
        )
        sections.append((virtual_address, max(virtual_size, raw_size), raw_pointer))

    def to_offset(rva):
        for address, size, pointer in sections:
            if address <= rva < address + size:
                return rva - address + pointer
        raise ValueError(f"RVA {rva:#x} is outside every section")

    names = []

    # Import directory (index 1): 20-byte descriptors, name RVA at +12.
    rva, size = struct.unpack_from("<II", data, directories + 1 * 8)
    if rva and size:
        offset = to_offset(rva)
        while True:
            fields = struct.unpack_from("<IIIII", data, offset)
            if fields == (0, 0, 0, 0, 0):
                break
            names.append(read_cstring(data, to_offset(fields[3])))
            offset += 20

    # Delay-load directory (index 13): 32-byte descriptors, name RVA at +4.
    rva, size = struct.unpack_from("<II", data, directories + 13 * 8)
    if rva and size:
        offset = to_offset(rva)
        while True:
            attributes, name_rva = struct.unpack_from("<II", data, offset)
            if attributes == 0 and name_rva == 0:
                break
            names.append(read_cstring(data, to_offset(name_rva)))
            offset += 32

    return names


def main(paths):
    if not paths:
        print(__doc__)
        return 2
    failed = False
    for path in paths:
        with open(path, "rb") as handle:
            names = imported_dlls(handle.read())
        bad = sorted({name for name in names if FORBIDDEN.match(name)})
        print(f"{path}: {len(names)} imports")
        for name in sorted({name.lower() for name in names}):
            print(f"  {name}")
        if bad:
            failed = True
            print(
                f"ERROR: {path} imports the Visual C++ runtime ({', '.join(bad)}); "
                "it will not start on a machine without the redistributable. "
                "Link the CRT statically (-C target-feature=+crt-static).",
                file=sys.stderr,
            )
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
