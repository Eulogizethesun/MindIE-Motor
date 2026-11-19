# p13 fixture line endings: pin the checkout form instead of rewriting frozen digests

Date: 2026-11-17 (iteration 57, p12 re-record blocker fix-up)
Owner: p13 fixtures / p12 gate re-record

## Problem

`fixtures/manifests/p13.json` registers the p13 goldens with their **CRLF**
sha256 values:

- `p13/policy_replay.json` = `70192e17…`
- `p13/arbitration_replay.json` = `05567a62…`
- `p13/affinity_scoring.json` = `3afcf894…`
- `p13/dynamic_bucket.json` = `188409ae…`
- `p13/tokenizer_equivalence.json` = `ce5d8fed…`
- the shard itself = `6a5bc35f…` (`fixtures/MANIFEST.json`)

The values were produced by `scripts/gen_p13_policy_fixtures.py` on the Windows
host, where `Path.write_text()` translates `\n` to `\r\n`. `.gitattributes`
(`* text=auto eol=lf`) normalizes the *blobs* to LF, so a Linux checkout sees LF
bytes and `python -I tools/parity/record.py --check` reports
`shard drifted: manifests/p13.json (expected 6a5bc35f…, got 2ab0b795…)`.

On the Linux gate surface this also makes `scripts/p12_gate.sh`'s `record` step
red (iteration 57, `out/r57-p12-gate.attempt1.log`), and it would equally break
the p0 clean-`git archive` parity check and the p21 clean-checkout parity.

## Decision

Do **not** rewrite the registered sha256 values: A12.1 makes
`fixtures/manifests/pN.json` append-only, and `check_manifest_append_only.py`
treats a changed `sha256` on a committed entry as a rewrite (only
`git_commit`/`cmd`/`provenance` may be added). Instead pin the stored form for
exactly the six affected paths:

```gitattributes
fixtures/manifests/p13.json -text
fixtures/p13/*.json -text
```

Consequences:

- the six files are stored byte-for-byte (CRLF) in the repository, so the
  worktree, a fresh linux-gate checkout and `git archive` all hash to the
  frozen digests on every platform (verified with a scratch repository: a fresh
  checkout and `git archive` both match all five corpus digests and the shard
  digest);
- unlike `text eol=crlf`, this needs no checkout step: `git checkout -f` writes
  the CRLF blob because its bytes differ from the previous LF worktree, and
  `git status --porcelain -- fixtures/` stays clean (a pinned `eol=crlf`
  checkout is skipped by a persistent worktree whose LF file git already
  considers up to date — observed on the gate host);
- `git add --renormalize` is required once to move the six index entries from
  their LF blobs to the verbatim CRLF bytes; the registered digests do not
  change;
- the p13 goldens are parsed as JSON by `policy_replay` / `arbitration_replay` /
  `affinity_scoring` / `dynamic_bucket` / `tokenizer_equivalence`, so CRLF on
  disk does not change any assertion.

Rejected alternatives:

- rewriting the five `sha256` values to their LF hashes — an A12.1 append-only
  rewrite, rejected by `check_manifest_append_only.py` for both `--at` and
  `--history`;
- `text eol=crlf` — a persistent gate worktree keeps the old LF form and
  `git checkout -f` skips it; forcing `git checkout-index -a -f` did not
  rewrite the up-to-date entries either;
- dropping `record.py --check` from `scripts/p12_gate.sh` — would leave the
  p21 clean-checkout parity broken and hide a real digest/checkout mismatch;
- changing the generator only — does not fix already frozen digests.

