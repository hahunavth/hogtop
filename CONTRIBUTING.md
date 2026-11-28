# Contributing to hogtop

hogtop is a Rust CLI that shows which coding agent uses the machine, and makes heavy commands take turns. [DESIGN.md](DESIGN.md) is the spec. Read it before you change behaviour, and change it in the same commit as the code.

## Build and test

The Rust toolchain is pinned in `.mise.toml` and `rust-toolchain.toml`. Run cargo through mise so the pinned version is used:

```sh
mise exec -- cargo build
mise exec -- cargo fmt --check
mise exec -- cargo clippy --all-targets --locked -- -D warnings
mise exec -- cargo test --locked
```

CI runs the last three commands on macOS and Linux.

A test asserts behaviour a user can observe: output, exit code, files, or which commands overlap. It never asserts a duration, because durations change with the load of the machine. Tests run without Docker; owner resolution is tested on recorded process trees and container lists.

When other agents are building on the same machine, put cargo in the hogtop queue:

```sh
hogtop --max-wait 100 -- mise exec -- cargo test
```

Exit code 75 means the wait ran out and the call kept its place in the line. Run the same command again.

## Commits

Use Conventional Commits, in the form `type(scope): summary`. The types are `feat`, `fix`, `test`, `ci`, `docs`, `build`, and `chore`. One commit carries one job.

The release notes come from these messages. `feat` and `fix` reach the changelog, and the other types do not.

## Pull requests

Keep one change in one branch. Say what the change does for a user and how you tested it. If the change moves a decision in DESIGN.md, say which decision moved and why.

Do not edit `.github/workflows/release.yml`. The `dist` command generates that file from `dist-workspace.toml`. After you change the configuration, install cargo-dist 0.33.1 and run `dist generate`.

The action pins in `release.yml` come from `[dist.github-action-commits]` in `dist-workspace.toml`. To move a pin, change it there and run `dist generate`. Dependabot skips `release.yml` for this reason. The `plan` job runs `dist generate --check` on a pull request, and fails when the pins and the generated file disagree.

## Releasing

release-please keeps a release PR open against `main`. The PR bumps the version in `Cargo.toml` and `Cargo.lock`, writes `CHANGELOG.md`, and updates `.release-please-manifest.json`. It opens the PR only. It does not create a tag or a GitHub Release, because `dist` creates the Release from the tag.

release-please opens the PR with `GITHUB_TOKEN`, so the PR does not start CI. Run the checks locally before you merge it.

### One-time setup

Do this once, in this order.

1. In the repository settings, under Actions, allow GitHub Actions to create and approve pull requests. release-please opens its PR with `GITHUB_TOKEN`, and without this setting the token cannot create the PR.
2. Under Security, turn on private vulnerability reporting. SECURITY.md and the issue template send reports there.
3. Create the tap repository `hahunavth/homebrew-tap`. Make it public and start it with a README. `dist` writes the formula to `Formula/` and manages the rest of the repository.
4. Create the environment `release` under Settings, then Environments. Add one deployment tag rule, `v*`, and allow no branches. Without the rule, any ref can use the environment and its secrets.
5. Add three secrets to the `release` environment.
   - `CARGO_REGISTRY_TOKEN`: a crates.io API token with scope `publish-new` for the crate `hogtop`.
   - `NPM_TOKEN`: an npm granular access token with "Read and write" access and "Bypass 2FA" turned on. Without bypass, npm refuses the publish when the account requires 2FA for writes. The package does not exist before the first publish, so select all packages, then narrow the token to `hogtop` after that release.
   - `HOMEBREW_TAP_TOKEN`: a fine-grained GitHub token with Contents read and write, on `hahunavth/homebrew-tap` only.

### Tag a release

The tag starts `.github/workflows/release.yml`. That workflow builds archives for macOS on arm64 and x86_64 and for Linux on x86_64 and arm64, plus the shell installer, the npm package, and the Homebrew formula. It creates the GitHub Release with attestations, then publishes to crates.io, npm, and the tap.

The first version is `0.1.0`. `.release-please-manifest.json` records `0.0.0` as the last release, and `release-please-config.json` sets `initial-version` to `0.1.0`.

To release:

1. Merge the release PR.
2. Tag the merged commit with the released version and push the tag:

   ```sh
   git tag v0.1.0
   git push origin v0.1.0
   ```

3. Relabel the merged release PR so release-please records the release:

   ```sh
   gh pr edit <number> --remove-label "autorelease: pending" --add-label "autorelease: tagged"
   ```

   The workflow creates the GitHub Release from the tag, so release-please never changes the label itself. While a merged release PR keeps `autorelease: pending`, release-please refuses to open the next release PR.

### When a publish job fails

crates.io, npm, and the tap publish in parallel after `host`. The `host` job creates the GitHub Release. A crate version and an npm version can each be published only once. The GitHub Release can only be created once.

Use "Re-run failed jobs". The rerun keeps the plan from the original run. It runs the failed job and `announce` again. It reads the secrets again. Fix the token and rerun the failed jobs.

Do not use "Re-run all jobs" to recover from a workflow bug. A rerun uses the workflow file from the tagged commit, so the bug stays. A workflow fix needs a new tag and a new version. Check the workflow on a branch before you tag.

### After the first release

Move both registries to trusted publishing, then delete the registry tokens. On crates.io, add a trusted publisher to the crate with repository `hahunavth/hogtop`, workflow `release.yml`, and environment `release`. On npm, add a GitHub Actions trusted publisher to the package with the same three values. Delete `CARGO_REGISTRY_TOKEN` and `NPM_TOKEN` from the environment. The publish workflows use the token when its secret is set and OIDC when it is not, so they keep working after this step.

### When the setup is incomplete

- If the tap repository or `HOMEBREW_TAP_TOKEN` is missing, the Homebrew job fails and names the cause. The GitHub Release exists before the publish jobs start, and crates.io and npm publish in their own jobs, so they still succeed.
- If `CARGO_REGISTRY_TOKEN` is missing and the crate has no trusted publisher, the crates.io job fails. If `NPM_TOKEN` is missing and the package has no trusted publisher, the npm job fails.
