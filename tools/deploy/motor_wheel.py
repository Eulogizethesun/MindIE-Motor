# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""Native members inside a packaged motor wheel.

p22 converted the wheel to a pure-data archive (``setup.py``: ``packages=[]``,
ELF ``scripts=[...]``, assets in ``data_files``). The archive therefore carries
the ELFs as ``<dist>-<version>.data/scripts/motor-*`` and the workload-shm
cdylib as ``<dist>-<version>.data/data/share/motor/lib/libmindie_workload_shm.so``.
Version-independent predicates are expressed as suffixes.

Coordinator has no Python ledger fallback: a deployable wheel must contain the
workload-shm cdylib. kv-conductor is packed when ``build.sh`` produced the binary.

``build.sh`` also retags the pep517 ``py3-none-any`` artifact with the host
architecture so x86_64 and aarch64 wheels do not collide. Both the filename
and ``*.dist-info/WHEEL`` ``Tag:`` become ``py3-none-linux_<arch>`` so pip on
Linux accepts the wheel (bare ``aarch64`` is not a PEP 425 platform tag).

CLI (called by ``build.sh``):

    python3 tools/deploy/motor_wheel.py assert-shm  <wheel>
    python3 tools/deploy/motor_wheel.py assert-kv   <wheel>
    python3 tools/deploy/motor_wheel.py retag       <wheel> <version>
"""

import base64
import hashlib
import platform
import sys
import zipfile
from pathlib import Path

WORKLOAD_SHM_WHEEL_SUFFIX = "data/share/motor/lib/libmindie_workload_shm.so"
KV_CONDUCTOR_WHEEL_SUFFIX = "data/scripts/motor-kv-conductor"

_REQUIRED_NATIVE_SUFFIXES = (WORKLOAD_SHM_WHEEL_SUFFIX,)
_MACHINE_ALIASES = {
    "x86_64": "x86_64",
    "amd64": "x86_64",
    "aarch64": "aarch64",
    "arm64": "aarch64",
}


def _archive_names(wheel_path: str) -> set[str]:
    with zipfile.ZipFile(wheel_path) as archive:
        return set(archive.namelist())


def list_missing_required_native_libs(wheel_path: str) -> list[str]:
    """Return required native archive members that ``wheel_path`` does not contain."""
    names = _archive_names(wheel_path)
    return [
        suffix
        for suffix in _REQUIRED_NATIVE_SUFFIXES
        if not any(name.endswith(suffix) for name in names)
    ]


def assert_motor_wheel_has_workload_shm(wheel_path: str) -> None:
    """Raise ValueError when the wheel is missing the workload-shm cdylib."""
    missing = list_missing_required_native_libs(wheel_path)
    if missing:
        raise ValueError(
            "refusing to emit motor wheel without required native library: "
            + ", ".join(missing)
            + ". Coordinator cannot start without libmindie_workload_shm.so "
            "(no Python ledger fallback). Build it via bash build.sh "
            "(cargo or WORKLOAD_SHM_PREBUILT) before pip wheel."
        )


def assert_motor_wheel_has_kv_conductor(wheel_path: str) -> None:
    """Raise ValueError when kv-conductor was built but not packed into the wheel."""
    if not any(
        name.endswith(KV_CONDUCTOR_WHEEL_SUFFIX) for name in _archive_names(wheel_path)
    ):
        raise ValueError(
            "refusing to emit motor wheel: kv-conductor binary was built but is "
            f"missing from the archive (…{KV_CONDUCTOR_WHEEL_SUFFIX})."
        )


def resolve_motor_wheel_platform_tag(*, machine: str | None = None) -> str:
    """Return the PEP 425 platform tag that replaces ``any`` on this host.

    Official Linux artifacts are ``linux_x86_64`` / ``linux_aarch64``. Machine
    aliases (``amd64``, ``arm64``) are normalized so CI and ``uname -m`` agree.
    """
    mach = (machine if machine is not None else platform.machine()).strip().lower()
    arch = _MACHINE_ALIASES.get(mach, mach.replace("-", "_") or "unknown")
    return f"linux_{arch}"


def arch_tagged_motor_wheel_name(version: str, *, platform_tag: str | None = None) -> str:
    """Keep the pep517 name and swap ``any`` for the Linux platform tag."""
    tag = platform_tag if platform_tag is not None else resolve_motor_wheel_platform_tag()
    return f"motor-{version}-py3-none-{tag}.whl"


def retag_motor_wheel_filename(
    wheel_path: str,
    version: str,
    *,
    platform_tag: str | None = None,
) -> str:
    """Rename the pep517 any-wheel and rewrite ``*.dist-info/WHEEL`` ``Tag:``.

    Filename and metadata both become ``py3-none-linux_<arch>``. ``RECORD`` is
    updated when that member exists. Returns the destination path. Filename is
    unchanged when already tagged; metadata is still rewritten so a stale
    ``py3-none-any`` Tag cannot linger.
    """
    src = Path(wheel_path)
    arch = platform_tag if platform_tag is not None else resolve_motor_wheel_platform_tag()
    dest = src.with_name(arch_tagged_motor_wheel_name(version, platform_tag=arch))
    if src.resolve() != dest.resolve():
        if dest.exists():
            dest.unlink()
        src.rename(dest)
    _rewrite_wheel_metadata_tag(dest, f"py3-none-{arch}")
    return str(dest)


def _record_sha256(data: bytes) -> str:
    digest = hashlib.sha256(data).digest()
    return "sha256=" + base64.urlsafe_b64encode(digest).rstrip(b"=").decode("ascii")


def _replace_wheel_tag_lines(raw: bytes, metadata_tag: str) -> bytes:
    text = raw.decode("utf-8")
    lines = text.splitlines(keepends=True)
    replaced = False
    out: list[str] = []
    for line in lines:
        if line.startswith("Tag:"):
            ending = "\r\n" if line.endswith("\r\n") else "\n" if line.endswith("\n") else ""
            out.append(f"Tag: {metadata_tag}{ending}")
            replaced = True
        else:
            out.append(line)
    if not replaced:
        raise ValueError("WHEEL metadata has no Tag: line")
    return "".join(out).encode("utf-8")


def _update_record_for_member(raw: bytes, member: str, data: bytes) -> bytes:
    digest = _record_sha256(data)
    size = str(len(data))
    lines = raw.decode("utf-8").splitlines(keepends=True)
    out: list[str] = []
    for line in lines:
        path = line.split(",", 1)[0]
        if path == member:
            ending = "\r\n" if line.endswith("\r\n") else "\n" if line.endswith("\n") else ""
            out.append(f"{member},{digest},{size}{ending}")
        else:
            out.append(line)
    return "".join(out).encode("utf-8")


def _dist_info_member(names: list[str], suffix: str) -> str | None:
    matches = [name for name in names if name.endswith(f".dist-info/{suffix}")]
    if len(matches) > 1:
        raise ValueError("wheel has multiple *.dist-info/" + suffix + " members")
    return matches[0] if matches else None


def _rewrite_wheel_metadata_tag(wheel_path: Path, metadata_tag: str) -> None:
    """Rewrite ``Tag:`` in ``*.dist-info/WHEEL`` and the matching RECORD row."""
    tmp_path = wheel_path.with_suffix(wheel_path.suffix + ".retag-tmp")
    with zipfile.ZipFile(wheel_path, "r") as src:
        names = src.namelist()
        wheel_member = _dist_info_member(names, "WHEEL")
        if wheel_member is None:
            raise ValueError("wheel is missing *.dist-info/WHEEL")
        record_member = _dist_info_member(names, "RECORD")
        contents = {info.filename: src.read(info.filename) for info in src.infolist()}
        infos = list(src.infolist())

    contents[wheel_member] = _replace_wheel_tag_lines(contents[wheel_member], metadata_tag)
    if record_member is not None:
        contents[record_member] = _update_record_for_member(
            contents[record_member], wheel_member, contents[wheel_member]
        )

    with zipfile.ZipFile(tmp_path, "w") as dest:
        for info in infos:
            dest.writestr(info, contents[info.filename])
    tmp_path.replace(wheel_path)


def _main(argv: list[str]) -> int:
    if len(argv) < 2:
        print("usage: motor_wheel.py assert-shm <wheel> | assert-kv <wheel> | retag <wheel> <version>", file=sys.stderr)
        return 2
    command = argv[0]
    try:
        if command == "assert-shm":
            assert_motor_wheel_has_workload_shm(argv[1])
        elif command == "assert-kv":
            assert_motor_wheel_has_kv_conductor(argv[1])
        elif command == "retag":
            print(retag_motor_wheel_filename(argv[1], argv[2]))
        else:
            print("motor_wheel.py: unknown command %s" % command, file=sys.stderr)
            return 2
    except (IndexError, ValueError, OSError) as error:
        print("[ERROR] %s" % error, file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(_main(sys.argv[1:]))
