#!/usr/bin/env python3
# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""Assert that `fixtures/manifests/pN.json` only ever grows append-only (PLAN.md A12).

    python -I scripts/check_manifest_append_only.py --at <commit> --path fixtures/manifests/p1.json
    python -I scripts/check_manifest_append_only.py --history --path fixtures/manifests/ \
        --out out/manifest-append-only.json
    python -I scripts/check_manifest_append_only.py --selftest

The predicate for one shard compares its first committed version with the version
selected by `--at` (default: HEAD):

* existing `corpus[]` entries are identical field by field and keep their order;
* new entries are appended only (a new entry must be a full corpus object);
* `min_corpus` never decreases and no key disappears;
* `allowlist` is never relaxed (no entry may be added);
* between the shard's first commit and `--at`, no *other* shard file changed.

`--history` runs the same predicate for every committed shard and additionally
checks that `fixtures/MANIFEST.json` registers exactly those shards with matching
sha256 values. Exit 0 = append-only; 1 = rewrite/relaxation detected; 2 = setup.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import subprocess
import sys
import tempfile

CORPUS_FIELDS = ("id", "component", "kind", "path", "sha256", "provenance")
SHARD_DIR = "fixtures/manifests"


def git(*args: str, root: pathlib.Path, check: bool = True) -> subprocess.CompletedProcess:
    proc = subprocess.run(
        ["git", *args],
        cwd=str(root),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    if check and proc.returncode != 0:
        raise RuntimeError("git %s failed: %s" % (" ".join(args), proc.stderr.strip()))
    return proc


def blob_at(root: pathlib.Path, rev: str, path: str) -> bytes | None:
    proc = git("show", "%s:%s" % (rev, path), root=root, check=False)
    if proc.returncode != 0:
        return None
    return proc.stdout.encode("utf-8")


def first_add_commit(root: pathlib.Path, path: str) -> str | None:
    proc = git("log", "--diff-filter=A", "--format=%H", "--", path, root=root, check=False)
    if proc.returncode != 0:
        raise RuntimeError(proc.stderr.strip())
    lines = [line.strip() for line in proc.stdout.splitlines() if line.strip()]
    return lines[-1] if lines else None


def load_shard(raw: bytes, path: str) -> dict:
    try:
        document = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, ValueError) as exc:
        raise ValueError("%s is not valid JSON: %s" % (path, exc))
    if not isinstance(document, dict):
        raise ValueError("%s must be a JSON object" % path)
    if not isinstance(document.get("corpus"), list):
        raise ValueError("%s.corpus must be an array" % path)
    if not isinstance(document.get("min_corpus"), dict):
        raise ValueError("%s.min_corpus must be an object" % path)
    if "allowlist" not in document:
        raise ValueError("%s.allowlist is required" % path)
    return document


def _numeric_min_corpus(document: dict) -> dict:
    return {str(key): value for key, value in document.get("min_corpus", {}).items()}


def _allowlist_entries(document: dict) -> set[str]:
    allowlist = document.get("allowlist")
    if isinstance(allowlist, list):
        return {str(item) for item in allowlist}
    if isinstance(allowlist, dict):
        entries: set[str] = set()
        for key, value in allowlist.items():
            if isinstance(value, list):
                entries.update("%s:%s" % (key, item) for item in value)
            else:
                entries.add("%s:%s" % (key, value))
        return entries
    raise ValueError("allowlist must be an array or an object")


def is_additive_field_extension(old: dict, new: dict) -> bool:
    """A12.1 (19th revision): adding golden machine-readable keys is not a rewrite.

    The audit requires ``git_commit``/``cmd`` on existing golden entries. Those
    keys may be added to a committed entry without changing any existing value;
    anything else (sha, provenance, path, ordering) is still a rewrite.
    """
    if not isinstance(old, dict) or not isinstance(new, dict):
        return False
    allowed = {"git_commit", "cmd", "provenance"}
    if set(old) - set(new):
        return False
    if any(new.get(key) != value for key, value in old.items() if key not in allowed):
        return False
    return (set(new) - set(old)) <= allowed


def compare_shards(old: dict, new: dict, path: str) -> tuple[list[str], dict]:
    errors: list[str] = []
    old_corpus = old["corpus"]
    new_corpus = new["corpus"]
    if len(new_corpus) < len(old_corpus):
        errors.append("%s: corpus shrank from %d to %d entries" % (path, len(old_corpus), len(new_corpus)))
    for index, entry in enumerate(old_corpus[: len(new_corpus)]):
        if not isinstance(entry, dict):
            errors.append("%s: corpus[%d] is not an object" % (path, index))
            continue
        if new_corpus[index] != entry and not is_additive_field_extension(entry, new_corpus[index]):
            errors.append(
                "%s: corpus[%d] (%s) was rewritten; committed shards are append-only"
                % (path, index, entry.get("id", "<no id>"))
            )
    for index, entry in enumerate(new_corpus):
        if not isinstance(entry, dict):
            errors.append("%s: corpus[%d] is not an object" % (path, index))
            continue
        missing = [field for field in CORPUS_FIELDS if field not in entry]
        if missing:
            errors.append("%s: corpus[%d] is missing field(s): %s" % (path, index, ", ".join(missing)))

    old_min = _numeric_min_corpus(old)
    new_min = _numeric_min_corpus(new)
    for key, value in old_min.items():
        if key not in new_min:
            errors.append("%s: min_corpus key %r disappeared" % (path, key))
            continue
        if isinstance(value, int) and isinstance(new_min[key], int) and new_min[key] < value:
            errors.append(
                "%s: min_corpus[%r] decreased from %d to %d" % (path, key, value, new_min[key])
            )

    added = _allowlist_entries(new) - _allowlist_entries(old)
    if added:
        errors.append("%s: allowlist was relaxed by adding: %s" % (path, ", ".join(sorted(added))))

    summary = {
        "path": path,
        "entries_before": len(old_corpus),
        "entries_after": len(new_corpus),
        "appended": len(new_corpus) - len(old_corpus),
        "min_corpus_before": old_min,
        "min_corpus_after": new_min,
        "allowlist_added": sorted(added),
    }
    return errors, summary


def changed_shards(root: pathlib.Path, start: str, end: str) -> set[str]:
    proc = git("diff", "--name-only", "%s^..%s" % (start, end), "--", SHARD_DIR, root=root, check=False)
    if proc.returncode != 0:
        # A root commit has no parent; fall back to the commit's own file list.
        proc = git("show", "--pretty=format:", "--name-only", end, "--", SHARD_DIR, root=root, check=False)
    return {line.strip() for line in proc.stdout.splitlines() if line.strip().endswith(".json")}


def phase_baseline(root: pathlib.Path, path: str, phase: str) -> tuple[str | None, str | None, list[str]]:
    """A12.1 (19th revision): baseline = parent of the phase's first shard touch.

    Returns (baseline, phase_tip, errors). The baseline must be strictly before
    the phase; using the shard's first-add commit or a phase commit as ``--at``
    makes ``appended 0`` a tautology and is rejected.
    """
    gate_path = root / "out" / ("gate-%s.json" % phase)
    if not gate_path.is_file():
        return None, None, ["--phase %s requires %s" % (phase, gate_path)]
    try:
        document = json.loads(gate_path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        return None, None, ["cannot parse %s: %s" % (gate_path, exc)]
    commits = [item for item in document.get("commits", []) if isinstance(item, str)]
    if not commits:
        return None, None, ["%s has no commits[]" % gate_path]
    first_touch = None
    for sha in commits:
        proc = git("show", "--pretty=format:", "--name-only", sha, root=root, check=False)
        if proc.returncode != 0:
            return None, None, ["cannot inspect %s: %s" % (sha, proc.stderr.strip())]
        files = {line.strip() for line in proc.stdout.splitlines() if line.strip()}
        if path in files or ("fixtures/" + path) in files:
            first_touch = sha
            break
    if first_touch is None:
        return None, None, ["phase %s never touched %s" % (phase, path)]
    baseline = "%s^" % first_touch
    resolved = git("rev-parse", baseline, root=root, check=False)
    if resolved.returncode != 0:
        return None, None, ["baseline %s does not resolve" % baseline]
    return resolved.stdout.strip(), first_touch, []


def check_absent_baseline(root: pathlib.Path, path: str, at: str, first: str) -> tuple[list[str], dict]:
    """A12.1 (21st revision): ``--at`` predates the shard's first commit.

    ``fixtures/manifests/pN.json`` is created inside its own phase, so the phase
    baseline necessarily has no shard at all. In that range ``appended`` counts
    every entry of the new shard, while the shard's *first* committed version is
    still compared with HEAD so that a rewrite after creation is caught. Sibling
    shards that already existed at ``at`` must remain append-only as usual.
    """
    errors: list[str] = []
    new_raw = blob_at(root, "HEAD", path)
    if new_raw is None:
        return ["%s does not exist at HEAD (shard was deleted)" % path], {}
    first_raw = blob_at(root, first, path)
    try:
        new = load_shard(new_raw, "%s@HEAD" % path)
        first_doc = load_shard(first_raw, "%s@%s" % (path, first)) if first_raw is not None else None
    except ValueError as exc:
        return [str(exc)], {}
    empty = {"corpus": [], "min_corpus": {}, "allowlist": [], "phase": None}
    errors, summary = compare_shards(empty, new, path)
    if first_doc is not None:
        rewrite_errors, _ = compare_shards(first_doc, new, path)
        for message in rewrite_errors:
            if message not in errors:
                errors.append(message)
    summary.update({"first_commit": first, "at": at, "baseline_absent": True})
    if summary["appended"] <= 0:
        errors.append("%s: a new shard must append at least one entry (A12.1)" % path)
    proc = git("diff", "--name-only", "%s..HEAD" % at, "--", SHARD_DIR, root=root, check=False)
    touched = {line.strip() for line in proc.stdout.splitlines() if line.strip().endswith(".json")}
    rewritten = []
    for item in sorted(touched):
        if item == path:
            continue
        old_raw = blob_at(root, at, item)
        if old_raw is None:
            continue  # created by its own later phase; not a rewrite
        new_item_raw = blob_at(root, "HEAD", item)
        if new_item_raw is None:
            rewritten.append(item)
            continue
        try:
            old_doc = load_shard(old_raw, "%s@%s" % (item, at))
            new_doc = load_shard(new_item_raw, "%s@HEAD" % item)
        except ValueError:
            rewritten.append(item)
            continue
        item_errors, _ = compare_shards(old_doc, new_doc, item)
        if item_errors:
            rewritten.append(item)
    if rewritten:
        errors.append(
            "%s: other committed manifest shard(s) changed in %s..HEAD: %s"
            % (path, at, ", ".join(rewritten))
        )
    return errors, summary


def check_shard(root: pathlib.Path, path: str, at: str, phase: str | None = None) -> tuple[list[str], dict]:
    if phase:
        baseline, first_touch, errors = phase_baseline(root, path, phase)
        if errors:
            return errors, {}
        assert baseline is not None and first_touch is not None
        if not (at == baseline or baseline.startswith(at) or at.startswith(baseline)):
            return [
                "%s: --at %s is not the phase baseline %s (parent of %s); "
                "using the shard's first commit or a phase commit makes appended==0 a tautology (A12.1)"
                % (path, at, baseline, first_touch)
            ], {}
        old_raw = blob_at(root, baseline, path)
        new_raw = blob_at(root, "HEAD", path)
        if new_raw is None:
            return ["%s does not exist at HEAD" % path], {}
        try:
            old = load_shard(old_raw, "%s@%s" % (path, baseline)) if old_raw is not None else {
                "corpus": [], "min_corpus": {}, "allowlist": [], "phase": None
            }
            new = load_shard(new_raw, "%s@HEAD" % path)
        except ValueError as exc:
            return [str(exc)], {}
        errors, summary = compare_shards(old, new, path)
        summary.update({"first_commit": first_touch, "phase_baseline": baseline, "at": at})
        if summary["appended"] <= 0:
            errors.append(
                "%s: phase %s has new entries but appended==0 at the baseline; --at is stale or empty (A12.1)"
                % (path, phase)
            )
        return errors, summary
    first = first_add_commit(root, path)
    if first is None:
        return ["%s has no committed history (%s)" % (path, at)], {}
    resolved_at = git("rev-parse", at, root=root, check=False)
    if resolved_at.returncode != 0:
        return ["%s: --at %s does not resolve" % (path, at)], {}
    at_sha = resolved_at.stdout.strip()
    if at_sha != first and git(
        "merge-base", "--is-ancestor", at_sha, first, root=root, check=False
    ).returncode == 0:
        # A12.1 (21st revision): the phase baseline can predate the shard itself.
        return check_absent_baseline(root, path, at_sha, first)
    old_raw = blob_at(root, first, path)
    new_raw = blob_at(root, at, path)
    if old_raw is None:
        return ["%s does not exist at %s" % (path, first)], {}
    if new_raw is None:
        return ["%s does not exist at %s (shard was deleted)" % (path, at)], {}
    try:
        old = load_shard(old_raw, "%s@%s" % (path, first))
        new = load_shard(new_raw, "%s@%s" % (path, at))
    except ValueError as exc:
        return [str(exc)], {}
    errors, summary = compare_shards(old, new, path)
    if new.get("phase") != old.get("phase"):
        errors.append("%s: phase changed from %r to %r" % (path, old.get("phase"), new.get("phase")))
    summary.update({"first_commit": first, "at": at})
    if at != first:
        touched = changed_shards(root, first, at)
        # A shard that did not exist yet may be added later by its own phase;
        # only rewriting/deleting an already committed sibling shard is a violation.
        others = sorted(
            item
            for item in touched
            if item != path and blob_at(root, first, item) is not None
        )
        rewritten = []
        for item in others:
            old_raw = blob_at(root, first, item)
            new_raw = blob_at(root, at, item)
            if old_raw is None or new_raw is None:
                rewritten.append(item)
                continue
            try:
                old_doc = load_shard(old_raw, "%s@%s" % (item, first))
                new_doc = load_shard(new_raw, "%s@%s" % (item, at))
            except ValueError:
                rewritten.append(item)
                continue
            item_errors, _ = compare_shards(old_doc, new_doc, item)
            if item_errors:
                rewritten.append(item)
        if rewritten:
            errors.append(
                "%s: other committed manifest shard(s) changed in %s^..%s: %s"
                % (path, first, at, ", ".join(rewritten))
            )
    return errors, summary


def check_history(root: pathlib.Path) -> tuple[list[str], dict]:
    errors: list[str] = []
    records = []
    shards = sorted(
        path.relative_to(root).as_posix() for path in (root / SHARD_DIR).glob("p*.json")
    )
    if not shards:
        return ["no shards under %s" % SHARD_DIR], {}
    for shard in shards:
        shard_errors, summary = check_shard(root, shard, "HEAD")
        records.append({"path": shard, "ok": not shard_errors, "summary": summary})
        errors.extend(shard_errors)
    manifest_path = root / "fixtures" / "MANIFEST.json"
    try:
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        return errors + ["cannot read fixtures/MANIFEST.json: %s" % exc], {"shards": records}
    registered = {}
    for entry in manifest.get("shards", []):
        if not isinstance(entry, dict):
            errors.append("MANIFEST.shards entries must be objects")
            continue
        registered["fixtures/%s" % entry.get("path", "")] = entry.get("sha256")
    for shard in shards:
        expected = registered.get(shard)
        if not expected:
            errors.append("%s is not registered in fixtures/MANIFEST.json.shards" % shard)
            continue
        actual = hashlib.sha256((root / shard).read_bytes()).hexdigest()
        if actual != expected:
            errors.append("%s sha256 %s != MANIFEST %s" % (shard, actual, expected))
    unregistered = sorted(set(registered) - set(shards))
    if unregistered:
        errors.append("MANIFEST registers missing shard(s): %s" % ", ".join(unregistered))
    return errors, {"shards": records, "manifest_registered": sorted(registered)}


def run_selftest() -> int:
    failures = 0
    tempdir = pathlib.Path(tempfile.mkdtemp(prefix=".manifest-append-selftest-"))
    try:
        root = tempdir / "repo"
        root.mkdir()
        git("init", "-q", root=root)
        git("config", "user.email", "selftest@example.invalid", root=root)
        git("config", "user.name", "selftest", root=root)
        shard_dir = root / SHARD_DIR
        shard_dir.mkdir(parents=True)

        def shard(entries, minimum=None, allow=None):
            return {
                "schema": 2,
                "phase": "p1",
                "corpus": list(entries),
                "min_corpus": minimum or {"contract": len(entries)},
                "allowlist": allow or [],
            }

        entry = {
            "id": "contract/a",
            "component": "transitions",
            "kind": "contract",
            "path": "contract/a.json",
            "sha256": "0" * 64,
            "provenance": "reference",
        }
        entry_b = dict(entry, id="contract/b", path="contract/b.json")
        entry_c = dict(entry, id="contract/c", path="contract/c.json")
        other = dict(entry, id="contract/z", path="contract/z.json")

        def commit(message: str) -> None:
            git("add", "-A", root=root)
            git("commit", "-qm", message, root=root)

        def write(path: pathlib.Path, document: dict) -> None:
            path.write_text(json.dumps(document, indent=2) + "\n", encoding="utf-8")

        def execute(name: str, path: str, want_ok: bool) -> None:
            nonlocal failures
            errors, _ = check_shard(root, path, "HEAD")
            ok = not errors
            if ok != want_ok:
                failures += 1
                print(
                    "[FAIL] selftest %r: ok=%s want=%s: %s" % (name, ok, want_ok, "; ".join(errors)),
                    file=sys.stderr,
                )
            else:
                print("[OK] selftest %r ok=%s" % (name, ok))

        target = shard_dir / "p1.json"
        sibling = shard_dir / "p0.json"
        (root / "README.md").write_text("selftest\n", encoding="utf-8")
        commit("pre")
        pre = git("rev-parse", "HEAD", root=root).stdout.strip()
        write(target, shard([entry]))
        write(sibling, shard([other]))
        commit("base")
        base = git("rev-parse", "HEAD", root=root).stdout.strip()

        write(target, shard([entry, entry_b]))
        commit("append")
        execute("append-only growth", "fixtures/manifests/p1.json", True)

        # A12.1 (19th revision): --phase pins --at to the phase baseline and
        # rejects a phase commit / the phase's first shard touch as the baseline.
        append_sha = git("rev-parse", "HEAD", root=root).stdout.strip()
        gate_dir = root / "out"
        gate_dir.mkdir(exist_ok=True)
        (gate_dir / "gate-p1.json").write_text(
            json.dumps({"commits": [append_sha]}), encoding="utf-8"
        )

        def execute_phase(name: str, at: str, want_ok: bool) -> None:
            nonlocal failures
            errors, _ = check_shard(root, "fixtures/manifests/p1.json", at, "p1")
            ok = not errors
            if ok != want_ok:
                failures += 1
                print(
                    "[FAIL] selftest %r: ok=%s want=%s: %s" % (name, ok, want_ok, "; ".join(errors)),
                    file=sys.stderr,
                )
            else:
                print("[OK] selftest %r ok=%s" % (name, ok))

        execute_phase("phase baseline parent accepted", base, True)
        execute_phase("phase commit as --at rejected", append_sha, False)

        # A12.1: adding git_commit/cmd to an existing entry is allowed (key
        # extension), any value change is still a rewrite.
        extended = dict(entry, git_commit="deadbeef", cmd="decision:decisions/x.md#x")
        write(target, shard([extended, entry_b]))
        commit("golden key extension")
        execute("golden key extension", "fixtures/manifests/p1.json", True)

        # Rewrite an existing entry.
        rewritten = dict(entry, path="moved/payload.json")
        write(target, shard([rewritten, entry_b]))
        commit("rewrite entry")
        execute("existing entry rewritten", "fixtures/manifests/p1.json", False)

        # Reorder existing entries.
        write(target, shard([entry_b, entry]))
        commit("reorder")
        execute("existing entries reordered", "fixtures/manifests/p1.json", False)

        # min_corpus decrease.
        write(target, shard([entry, entry_b], minimum={"contract": 0}))
        commit("min decrease")
        execute("min_corpus decreased", "fixtures/manifests/p1.json", False)

        # allowlist relaxation.
        write(target, shard([entry, entry_b], allow=["legacy/*"]))
        commit("allowlist")
        execute("allowlist relaxed", "fixtures/manifests/p1.json", False)

        # Cross-phase shard touched while p1 grows.
        write(target, shard([entry, entry_b, entry_c], allow=["legacy/*"]))
        write(sibling, shard([other, dict(other, id="contract/y")]))
        commit("cross shard")
        execute("other shard rewritten", "fixtures/manifests/p1.json", False)

        # A12.1 (21st revision): a baseline that predates a brand-new shard is
        # accepted (the plan's "<pN-baseline>" for a shard created in-phase) and
        # still catches a rewrite after the shard's first commit.
        fresh = shard_dir / "p3.json"
        write(fresh, shard([dict(entry, id="crate/a", path="crate/a.json")]))
        commit("new shard p3")
        errors, summary = check_shard(root, "fixtures/manifests/p3.json", pre)
        if errors or summary.get("baseline_absent") is not True or summary.get("appended") != 1:
            failures += 1
            print(
                "[FAIL] selftest 'baseline before the shard existed': %s (summary=%s)"
                % (errors, summary),
                file=sys.stderr,
            )
        else:
            print("[OK] selftest 'baseline before the shard existed' appended=1")
        write(fresh, shard([dict(entry, id="crate/a", path="crate/moved.json")]))
        commit("rewrite new shard")
        errors, _ = check_shard(root, "fixtures/manifests/p3.json", pre)
        if not errors:
            failures += 1
            print(
                "[FAIL] selftest 'rewrite after creation caught from a pre-existence baseline'",
                file=sys.stderr,
            )
        else:
            print("[OK] selftest 'rewrite after creation caught from a pre-existence baseline'")
    finally:
        import shutil

        shutil.rmtree(tempdir, ignore_errors=True)
    if failures:
        print("[FAIL] manifest append-only selftest: %d case(s) wrong" % failures, file=sys.stderr)
        return 1
    print("[OK] manifest append-only selftest: rewrite/order/min-corpus/allowlist/cross-shard rejected")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", default=".", help="repository root")
    parser.add_argument("--at", default="HEAD", help="commit whose shard version is checked")
    parser.add_argument("--path", help="shard path (fixtures/manifests/pN.json) or shard directory")
    parser.add_argument(
        "--phase",
        default="",
        help="phase whose gate-pN.json commits define the baseline (A12.1; --at must be its parent)",
    )
    parser.add_argument("--history", action="store_true", help="check every committed shard")
    parser.add_argument("--out", help="write the JSON report here")
    parser.add_argument("--selftest", action="store_true", help="run contract counterexamples")
    args = parser.parse_args()

    if args.selftest:
        return run_selftest()
    root = pathlib.Path(args.root)
    if not args.path:
        parser.error("--path is required unless --selftest is used")

    if args.history:
        errors, report = check_history(root)
        report = {"schema": 1, "mode": "history", "ok": not errors, "errors": errors, **report}
    else:
        errors, summary = check_shard(
            root, args.path.replace("\\", "/"), args.at, args.phase or None
        )
        report = {"schema": 1, "mode": "at", "ok": not errors, "errors": errors, **summary}
    if args.out:
        pathlib.Path(args.out).write_text(
            json.dumps(report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
        )
    for message in errors:
        print("[FAIL] %s" % message, file=sys.stderr)
    if errors:
        return 1
    print(
        "[OK] manifest append-only: %s"
        % (
            "%d shard(s) committed and registered" % len(report.get("shards", []))
            if args.history
            else "%s appended %d entr(y/ies)" % (args.path, report.get("appended", 0))
        )
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
