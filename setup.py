# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
#
# p22 pure-data wheel (PLAN §p22 细节 / A27).
#
#   * `name="motor"`, `packages=[]`: the wheel ships no Python module, so
#     ``import motor`` fails and no ``motor/`` directory ever lands in
#     site-packages (PEP 420 would otherwise make the import succeed falsely).
#   * every ``motor-*`` ELF is installed through ``scripts=[...]``; the wheel
#     member is ``<dist>-<version>.data/scripts/<binary>``.
#   * runtime assets (workload-shm cdylib, dispatch table, deployer templates)
#     travel through ``data_files`` under ``share/motor``; images copy that tree
#     to ``/opt/motor``.

from pathlib import Path

from setuptools import setup

try:  # setuptools <= 83 exposes the command module; 84 removed it.
    from setuptools.command.build_scripts import build_scripts as _build_scripts
except ImportError:  # pragma: no cover - version shim
    # Import through the `distutils` name (setuptools' distutils shim); importing
    # `setuptools._distutils...` directly breaks setuptools' monkey patching.
    from distutils.command.build_scripts import build_scripts as _build_scripts

try:
    from setuptools.command.install_scripts import install_scripts as _install_scripts
except ImportError:  # pragma: no cover - version shim
    from distutils.command.install_scripts import install_scripts as _install_scripts

_ROOT = Path(__file__).resolve().parent


class _CopyElfBuildScripts(_build_scripts):
    """Copy ``motor-*`` ELF payloads without distutils' Python-script rewrite.

    distutils' ``build_scripts`` reads every entry through ``tokenize.open`` to
    rewrite shebangs; that fails on ELF binaries. The payload is copied byte for
    byte and marked executable instead, so the wheel member stays
    ``<dist>-<version>.data/scripts/<binary>``.
    """

    def run(self) -> None:
        self.mkpath(self.build_dir)
        for script in self.distribution.scripts or []:
            target = (Path(self.build_dir) / Path(script).name)
            self.copy_file(script, str(target))
            target.chmod(0o755)


class _CopyElfInstallScripts(_install_scripts):
    """Install the copied ELF payloads into the scripts scheme."""

    def run(self) -> None:
        if not self.skip_build:
            self.run_command("build_scripts")
        self.mkpath(self.install_dir)
        for script in self.distribution.scripts or []:
            source = Path(self.build_dir) / Path(script).name
            target = (Path(self.install_dir) / Path(script).name)
            self.copy_file(str(source), str(target))
            target.chmod(0o755)


def _data_files() -> list[tuple[str, list[str]]]:
    entries: list[tuple[str, list[str]]] = []
    shm_lib = _ROOT / "motor" / "coordinator" / "workload_shm_rs" / "lib" / "libmindie_workload_shm.so"
    if shm_lib.is_file():
        entries.append(("share/motor/lib", [str(shm_lib)]))
    dispatch = _ROOT / "capabilities" / "runtime-dispatch.json"
    if dispatch.is_file():
        entries.append(("share/motor/capabilities", [str(dispatch)]))
    examples = _ROOT / "examples"
    if examples.is_dir():
        grouped: dict[str, list[str]] = {}
        for path in sorted(examples.rglob("*")):
            if not path.is_file():
                continue
            if path.suffix == ".py" or "__pycache__" in path.parts:
                continue
            relative = path.relative_to(examples).parent
            target = "share/motor/examples"
            if str(relative) != ".":
                target = target + "/" + str(relative).replace("\\", "/")
            grouped.setdefault(target, []).append(str(path))
        entries.extend(sorted(grouped.items()))
    return entries


setup(
    name="motor",
    version="3.1.0",
    description="MindIE Motor runtime: Rust binaries and data files (no Python package).",
    packages=[],
    py_modules=[],
    scripts=[
        "motor/kv_conductor/bin/motor-kv-conductor",
        "motor/node_manager/bin/motor-node-manager",
        "motor/node_manager/bin/motor-kv-shim",
        "motor/controller/bin/motor-controller",
        "motor/coordinator/bin/motor-coordinator",
        "motor/coordinator/bin/motor-register",
        "motor/deployer/bin/motor-deploy",
        "motor/deployer/bin/motor-probe",
        "motor/deployer/bin/motor-prestop",
        "motor/deployer/bin/motor-tools",
    ],
    data_files=_data_files(),
    cmdclass={
        "build_scripts": _CopyElfBuildScripts,
        "install_scripts": _CopyElfInstallScripts,
    },
    python_requires=">=3.11",
    install_requires=[],
    zip_safe=False,
)
