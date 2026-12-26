#!/usr/bin/env python3
"""Writes src/collect/linux_gpu/intel_names.rs: intel_names.py BTOP_SRC

The device ids come from the kernel's lists that btop has (i915_pciids.h, i915_pciids_local.h and xe_pciids.h of
src/linux/intel_gpu_top, MIT licence of Intel Corporation), whose macros name the platform. Each platform's public name
and graphics version are the lines below, spelled as btop shows them. What btop calls each of the 65,536 ids is in tests/golden/intel_names.tsv, and a
unit test holds the table to it. (rtop, Apache-2.0; original)"""
import re
import sys
from pathlib import Path

# the macros' prefix, the platform's name, its graphics version
PLATFORMS = """
I810 Solano 1
I815 Whitney 1
I830 Almador 2
I845G Brookdale 2
I85X Montara 2
I865G Spingdale 2
I915G Grantsdale 3
I915GM Alviso 3
I945G Lakeport 3
I945GM Calistoga 3
G33 Bearlake 3
PNV Pineview 3
I965G Broadwater 4
I965GM Crestline 4
G45 Eaglelake 4
GM45 Cantiga 4
ILK_D Ironlake 5
ILK_M Arrandale 5
SNB Sandybridge 6
IVB Ivybridge 7
HSW Haswell 7
VLV Valleyview 7
BDW Broadwell 8
CHV Cherryview 8
SKL Skylake 9
BXT Broxton 9
KBL Kabylake 9
AML_KBL Kabylake 9
GLK Geminilake 9
CFL Coffeelake 9
AML_CFL Coffeelake 9
WHL Coffeelake 9
CML Cometlake 9
CNL Cannonlake 10
ICL Icelake 11
EHL Elkhartlake 11
JSL Jasperlake 11
TGL Tigerlake 12
RKL Rocketlake 12
DG1 Dg1 12
DG2 Dg2 12
ATS Ats_m 12
ADLS Alderlake_s 12
RPLS Raptorlake_s 12
ADLP Alderlake_p 12
RPLP Alderlake_p 12
RPLU Alderlake_p 12
ADLN Alderlake_n 12
MTL Meteorlake 12
ARL Meteorlake 12
PVC Pontevecchio 12
LNL Lunarlake 20
BMG Battlemage 20
"""

HEADER = """// The device ids are from i915_pciids.h, i915_pciids_local.h and xe_pciids.h, which igt-gpu-tools
// (https://gitlab.freedesktop.org/drm/igt-gpu-tools, commit 0f02dc17) has from the Linux kernel:
//
// Copyright 2013 Intel Corporation
// Copyright © 2022 Intel Corporation
//
// Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated
// documentation files (the "Software"), to deal in the Software without restriction, including without limitation the
// rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit
// persons to whom the Software is furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice (including the next paragraph) shall be included in all copies or
// substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE
// WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.  IN NO EVENT SHALL THE AUTHORS OR
// COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
// OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
//
// The rest: rtop, Apache-2.0; original, not ported. Written by tools/golden/intel_names.py: do not edit.

//! The names of Intel's gpus, as btop shows them.

/// A platform's name, its graphics version and its device ids
type Platform = (&'static str, u32, &'static [u16]);

/// The name that btop shows for the device <id>
pub fn name(id: u16) -> String {
    let platform = PLATFORMS.iter().find(|(.., ids)| ids.contains(&id));
    let (name, version, _) = platform.unwrap_or(&("(unknown)", 0, &[]));
    format!("Intel {name} (Gen{version})")
}

#[rustfmt::skip]
const PLATFORMS: &[Platform] = &[
"""


def lists(folder):
    """MACRO -> its own ids, without those of the macros that it names. btop has the xe driver's only of the platforms that
    the i915 lists lack"""
    found, older = {}, set()
    for file in ("i915_pciids.h", "i915_pciids_local.h", "xe_pciids.h"):
        text = (folder / file).read_text().replace("\\\n", " ")
        older = {name.split("_")[0] for name in found}
        for name, body in re.findall(r"#define\s+(?:INTEL|XE)_(\w+)_IDS\(MACRO__, \.\.\.\)[ \t]*(.*)", text):
            if file.startswith("xe") and name.split("_")[0] in older:
                continue
            ids = found.setdefault(name, [])
            ids += [int(i, 16) for i in re.findall(r"MACRO__\((0x[0-9A-Fa-f]+)", body)]
    return found


def main():
    platforms = [line.split() for line in PLATFORMS.strip().splitlines()]
    ids = {prefix: set() for prefix, *_ in platforms}
    for macro, own in lists(Path(sys.argv[1]).expanduser() / "src/linux/intel_gpu_top").items():
        prefixes = [p for p in ids if macro == p or macro.startswith(p + "_")]
        if own and not prefixes:
            sys.exit(f"no platform for {macro}")
        if own:
            ids[max(prefixes, key=len)].update(own)
    merged, seen = {}, set()
    for prefix, name, version in platforms:
        merged.setdefault((name, version), []).extend(sorted(ids[prefix] - seen))
        seen |= ids[prefix]
    out = HEADER
    for (name, version), numbers in merged.items():
        words = [f"{n:#06x}," for n in sorted(numbers)]
        rows = [" ".join(words[i:i + 14]) for i in range(0, len(words), 14)]
        out += f'    ("{name}", {version}, &[\n' + "".join(f"        {row}\n" for row in rows) + "    ]),\n"
    path = Path(__file__).parents[2] / "src/collect/linux_gpu/intel_names.rs"
    path.write_text(out + "];\n")
    print(f"{path}: {len(seen)} ids")


main()
