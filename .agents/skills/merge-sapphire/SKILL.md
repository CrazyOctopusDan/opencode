---
name: merge-sapphire
description: Sync upstream dev into the Sapphire/TravelSky dev-sapphire branch using the current OpenCode architecture, port enterprise behavior, and verify login, model access, reporting, and Windows/Linux CLI and Desktop packaging.
---

# Merge Sapphire

Use for upstream updates to `dev-sapphire`. Read the repository's current `AGENTS.md` and [enterprise baseline](../../../travelsky/changes-baseline.md). The [v2 migration record](../../../travelsky/migration-v2.md) is historical evidence, not a permanent upstream version or test-count requirement.

## Integration policy

- Prefer the current upstream architecture; adapt the documented enterprise behavior to it. The baseline describes outcomes and current entrypoints, not files or Provider nesting that must survive unchanged.
- Do not restore the removed legacy runner, CLI, auth contexts, or unused tracing implementation to satisfy an obsolete checklist. When upstream replaces an entrypoint, update its baseline mapping and validation together.
- Company login and local OpenCode server authentication are separate. Preserve native Desktop automatic connection and internal server authentication. Follow the baseline's login UI scope; do not introduce QR/pairing/setup steps into company login.
- A normal update is a semantic merge. The v2 migration's history-only `ours` merge was a one-time integration; never repeat it as the routine update strategy or use whole-tree replacement to hide conflicts.

## Resolve the source and merge

1. Inspect status, branch, remotes, worktrees, and the source/target SHAs. Check the previous merge parents, merge base and left/right commit counts. Compare the remote and local dev and target tips before and after fetching. Compare the release tag separately, since a package version may span many dev commits. Preserve unrelated user changes; use an isolated worktree if necessary. Do not reset or silently stash user work.
2. If asked to pull remote dev, fetch the configured source remote (normally `origin`), then fast-forward local `dev` to `origin/dev`. If `dev` diverged, inspect the commits and resolve the intended source before merging; do not overwrite it. If asked only to merge an already-synced local `dev`, use that ref and record its SHA.
3. Switch to `dev-sapphire` and merge the resolved source. In a normal merge on that branch, ours is Sapphire and theirs is upstream. Inspect base/ours/theirs for business conflicts; a clean merge still needs behavior checks.
4. Use upstream `bun.lock` as the starting dependency graph, then reconcile the merged manifests and enterprise dependencies (currently Core's `sm-crypto`) with Bun. Do not discard enterprise dependencies by accepting the lockfile alone. Review the resulting diff and verify a frozen install is consistent.
5. When the public API changes, run `bun run generate` and `bun run check:generated` in `packages/protocol`, then `bun run generate` in `packages/client` with the required Rust formatter available. Review OpenAPI, TS, Rust, plugin and skill outputs together. Never hand-edit generated files.
6. Update the enterprise baseline when behavior, entrypoints, verification commands, or supported artifacts change. Record intentional removals/replacements and verification gaps. Do not rewrite the historical migration results as if newly verified.

## Verification

- Compare `bun --version` with root `package.json`'s `packageManager`; use the required version before install/check/build.
- Run `git diff --check`, inspect unresolved paths and conflict markers, then `bun run check` at the repository root. Tests run from package directories. Use the baseline's focused tests and add connected upstream tests for changed integration points.
- Before writing/changing tests, read the matching `.opencode/skills` test skill. For package iteration use `bun typecheck`; when Bun and TypeScript disagree, follow current `AGENTS.md` and `typecheck:tsc`.
- If auth/shell/connection UI changed, verify unauthenticated startup, successful login, logout/expiry, reconnection, and input/button alignment. Use isolated fixtures for synthetic acceptance. Check the current Rune workspace rules before touching Desktop. Use the live TUI guidance in `AGENTS.md`; do not replace the user's live server to run a smoke test.
- Check the actual metric payload `toolVersion` in `packages/core/src/travelsky/metric.ts` against the source release and merged root/Core/CLI versions. Keep it a release short version within the backend's 15-character limit, without a dev suffix; retain empty `ideVersion`. Run its version regression test. Do not truncate a version that exceeds the contract.

- Test the real CLI login, run, logout and service entrypoints with an isolated profile and synthetic company endpoint. Confirm anonymous loopback access fails, token export/import is blocked, model secrets stay private and re-login refreshes existing model routes. Check transient network failure separately from expired credentials.
- Exercise two grants with the same wire model under one provider and another under a different provider. Check response order, stable selection after reordering, per-row limits, endpoint, credentials, revocation and ambiguous history. Check the original wire model in generation and reporting.
- For Windows data moves, check the packaged CLI and Desktop against one fixed bootstrap. Exercise concurrent use, old overrides, an existing target, WAL-only history, attachments and settings, interrupted pointer replacement, a missing drive and restart. Record synthetic pointer checks, actual helper execution and interactive cross-drive migration separately.
- For a requested second review, use the authorized company tool from an empty directory with only a synthetic description, repository access, tools, MCP and session persistence disabled. Keep its findings separate from observed results. Do not disclose internal code, credentials, hostnames or paths.

## Packaging audit

1. Compare upstream `.github/workflows/release.yml`, `.github/release/plan-release.sh`, setup-bun, `packages/cli/script/build.ts` and the Rune release scripts with both fork workflows. Preserve repository, ref and actor checks, inspect every destination, and restrict fork jobs to read-only source plus build artifacts. Keep the intended push and dispatch triggers. Do not run external CI, push, tag or publish without authorization.
2. Resolve Bun and Node versions from the source and setup action. Inspect both lockfiles and target-specific native dependencies. Run a frozen install, then Cargo metadata and checks from `packages/desktop`. For release packaging, build Rune Web first and stamp the Desktop version in a disposable build copy. Label any local `--skip-web-ui` build as headless.
   - Check fork-only Rust callers against the merged crate dependencies and function signatures in both Web and native builds. At `209043794a`, upstream replaced `sha2` with `rune-sha` and split the password field label and placeholder. A clean merge left stale calls in the login gate and native relocation code. Preserve the lowercase SHA-256 credential identifier and streaming file verification.
3. Exercise `travelsky/pack/cli.sh` for the requested platform. Check dynamic libraries, PTY, ripgrep, executable architecture and SHA-256 against the extracted archive. A successful cross-compile can omit OpenTUI. Pass that exact CLI to `scripts/fetch-cli.mjs` via `OPENCODE_RUNE_CLI_BIN`. Compare shipped and staged hashes and version files. Check missing-sidecar failure and stop a same-version stale service before retesting.
4. Windows first. Inspect normal and delay imports of the thin EXE, DLL, sidecar and embedded modules. Check locale files and the Microsoft VC runtime beside the CLI and its staged copy. Use the final ZIP on a clean Windows user without dev tools or preinstalled VC redistributables. Start outside the checkout from a writable non-system drive, test a moved folder and non-ASCII path, and check the service, login, long paths, same-drive data and failure on unwritable storage. Verify the setup payload has no portable marker.
5. Linux. Verify the executable bits and relative `bin/opencode` and `share/opencode` from a fresh tar.zst extraction, AppImage extraction without FUSE, and symbol versions of each ELF including optional modules. Test core startup on the minimum supported distribution without root, and exercise any feature with a higher runtime requirement separately.
6. Run `travelsky/pack/verify.py` and `smoke.py` with the appropriate archives and native runners. Verify both CLI archives and both Desktop families, including output paths and upload failure on missing files. A version banner, a build-host launch and a clean target-system launch establish different facts.

## Completion

Report source SHA/version, target branch/HEAD, conflicts and semantic adaptations, lockfile handling, baseline updates, metric version alignment, and verification results. Distinguish local/static checks, synthetic browser tests, actual Windows/Linux CI/artifacts, and live company acceptance. State dirty/committed/pushed status. A merge request does not by itself authorize a remote push or publication.
