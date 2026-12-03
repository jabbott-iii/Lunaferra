# 05 — Release

A pushed tag `v<version>` publishes Lunaferra's crates on crates.io at that version, through the
release workflow, `.github/workflows/release.yml`. Version 0.1.0 only reserves the crates' names
(ADR-0052: publish every crate at 0.1.0 from a version tag, to reserve its name). This document
covers versioning, the one-time setup, how to make a release, and what the workflow does. M12.1
completes it with build profiles and the release checklist before M12's first release.

## Versioning

- All the crates share one version: `version` in `[workspace.package]` in the root `Cargo.toml`,
  which every member inherits with `version.workspace = true`. Each `version` in
  `[workspace.dependencies]` repeats it, because a published crate finds the crates it depends on
  on crates.io by that version. The tag that releases it is `v<version>`, such as `v0.1.0`.
- Before 1.0, Cargo treats a change in the minor number, such as 0.1 to 0.2, as breaking, and a
  change in the last number as compatible.
- Version 0.1.x reserves the names. Its API counts as published, in the sense of **Public API** in
  `.claude/rules/rust.md`, only from M12's first release (ADR-0052).

## What a release publishes

The 19 crates that the crate map in [`01-architecture.md`](01-architecture.md#crate-map) marks for
crates.io, each at the workspace's version, with the code it holds at the tagged commit. The test
tools, `lunaferra-testkit`, `lunaferra-fuzz`, `lunaferra-webtest`, and `xtask`, set
`publish = false`, and Cargo leaves them out. Cargo also drops `lunaferra-testkit` from the
published crates' dev-dependencies, because its entry in `[workspace.dependencies]` has no version.

A published version can't be changed or published again. If one is wrong, yank it with
`cargo yank --version <version> <crate>`, which keeps new lock files from choosing it, and release
a new version.

## Setting it up, once

The workflow needs a crates.io API token, kept in a GitHub environment (a named set of secrets that
only the jobs and refs it allows can read).

1. Sign in to [crates.io](https://crates.io) with the GitHub account `jabbott-iii`. Open **Account
   Settings**, then **API Tokens**, and select **New Token**. Name it `Lunaferra release workflow`,
   choose the scopes `publish-new` and `publish-update`, and limit its crates to `lunaferra*`. Copy
   the token; crates.io shows it only once.
2. On GitHub, open the repository's **Settings**, then **Environments**, and select **New
   environment**. Name it `crates-io`.
3. In the environment, under **Deployment branches and tags**, choose **Selected branches and
   tags**, and add a rule for tags that match `v*`. Only a run for such a tag can read its secrets.
4. Under **Environment secrets**, add the secret `CARGO_REGISTRY_TOKEN`, with the token as its
   value.
5. Optionally, protect the tags: under **Settings**, **Rules**, then **Rulesets**, add a tag
   ruleset that targets `v*` and restricts creations, updates, and deletions to the owner, so no
   one else can start a release or move a released tag.

## Making a release

1. For a version after 0.1.0, raise `version` in `[workspace.package]` and each `version` in
   `[workspace.dependencies]` in the root `Cargo.toml`, then run `cargo check --workspace` to
   update `Cargo.lock`, and run every check in "Definition of done" in
   [`../CLAUDE.md`](../CLAUDE.md).
2. Merge the change to `main`, and wait for CI to pass on that commit.
3. Check out that commit, then tag it and push the tag:

   ```bash
   make release VERSION=v0.1.0
   ```

   The root `Makefile` first checks what the workflow's gate will: that `VERSION` is `v` and the
   version in `HEAD`'s `Cargo.toml`, and that `HEAD` is on the remote's `main`. It also refuses a
   tag the remote has already. `DRY_RUN=1` runs only the checks and prints the tag and the push it
   would run, and `REMOTE=` names a remote other than `origin`. Without `make`, the same tag and
   push are:

   ```bash
   git tag -a v0.1.0 -m "Lunaferra 0.1.0"
   git push origin refs/tags/v0.1.0
   ```

4. Watch the **Release** workflow on the repository's **Actions** tab. It ends when every crate is
   on crates.io at the version.

One release runs at a time. GitHub keeps only the newest run that waits for it and cancels any
older one, so push the next tag once the release before it has finished.

## The workflow

1. **`gate`** stops the run unless:
   - the tag is `v` and the version in the tagged commit's `Cargo.toml`;
   - the tagged commit is on `main`;
   - and CI has a passing run for a push of that commit.

   A tag pushed before CI passes fails here. Run the workflow again once CI passes.
2. **`publish`**, in the `crates-io` environment, runs
   `cargo publish --workspace --locked` with `CARGO_REGISTRY_TOKEN`. Cargo packages every crate and
   builds each from its package before it uploads any, then uploads them in the order of their
   dependencies, waiting for each to show in the crates.io index before the crates that need it.
   - crates.io lets an account publish 5 new crates at once, then one every 10 minutes, and
     refuses the rest with status 429. The job then waits 10 minutes and tries again, leaving out
     the crates already there, which it finds by asking the crates.io API for each crate's version.
     The first release, of 19 new crates, takes about 140 minutes. crates.io limits new versions of
     crates that exist much less, so a later release isn't expected to wait.
   - A crate that is slow to show in the index makes Cargo time out; the job waits a minute and
     tries again.
   - Any other error ends the job, with nothing more published. When the cause is outside the code,
     such as a missing or expired token, fix it and select **Re-run failed jobs**: the new attempt
     leaves out the crates already published. When the cause is in the code, leave the tag on its
     commit, fix the code on `main`, and release the next version, such as 0.1.1.
