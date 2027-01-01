# Verification policy

Apply these defaults throughout the repository unless the user requests a different scope.

- **Unchanged code or status requests.** Check the working tree and read existing GitHub checks for the exact commit under review. Do not rerun tests or restart CI just to report status.
- **Code changes.** Run only the tests that exercise the changed behavior and affected callers. Add a focused regression test for a bug fix.
- **Algorithm changes.** Also run the affected Verus proofs and mutation tests. With `VERUS` configured, use `python3 scripts/check-entries.py --module <module> --mutations` for each relevant module.
- **Documentation only.** Validate the offline manual with `python scripts/manual/build.py` in the manual environment described in the README. For agent instructions alone, review the diff and run `git diff --check`.
- **Releases.** Require successful full CI on the exact release commit on `main` and all release qualification checks. Reuse successful results for that commit. Follow publication through completion.

Outside a release, do not wait for full CI unless the user explicitly asks. Leave automatic GitHub checks running. Report what passed, failed, remains pending or was not checked. Never treat a green run on an earlier commit as confirmation of the current one.
