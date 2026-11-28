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

The action pins in `release.yml` come from `[dist.github-action-commits]` in `dist-workspace.toml`. To move a pin, change it there and run `dist generate`. Dependabot skips `release.yml` for this reason. `dist plan` fails on a pull request when the pins and the generated file disagree.

## Releasing

release-please keeps a release PR open against `main`. The PR bumps the version in `Cargo.toml` and `Cargo.lock`, writes `CHANGELOG.md`, and updates `.release-please-manifest.json`. It opens the PR only. It does not create a tag or a GitHub Release, because `dist` creates the Release from the tag.

release-please opens the PR with `GITHUB_TOKEN`, so the PR does not start CI. Run the checks locally before you merge it.

To release:

1. Merge the release PR.
2. Tag the merged commit with the released version and push the tag:

   ```sh
   git tag v0.1.0
   git push origin v0.1.0
   ```

The tag starts `.github/workflows/release.yml`. That workflow builds archives for macOS on arm64 and x86_64 and for Linux on x86_64 and arm64, plus the shell installer, the npm package, and the Homebrew formula. It creates the GitHub Release with attestations, then publishes to crates.io, npm, and the tap.

The first version is `0.1.0`. `.release-please-manifest.json` records `0.0.0` as the last release, and `release-please-config.json` sets `initial-version` to `0.1.0`.

### One-time setup

Do this once, in this order.

1. Create the tap repository `hahunavth/homebrew-tap`. Make it public and start it with a README. `dist` writes the formula to `Formula/` and manages the rest of the repository.
2. Create the environment `release` in the hogtop repository, under Settings, then Environments. Add one deployment tag rule, `v*`, and allow no branches.
3. Add three secrets to the `release` environment:
   - `CARGO_REGISTRY_TOKEN`: a crates.io API token with scope `publish-new` for the crate `hogtop`.
   - `NPM_TOKEN`: an npm granular access token with read and write access. The package does not exist before the first publish, so select all packages, then narrow the token to `hogtop` after that release.
   - `HOMEBREW_TAP_TOKEN`: a fine-grained GitHub token with Contents read and write, on `hahunavth/homebrew-tap` only.
4. Publish `v0.1.0` with the tokens in place. The first publish of a crate or a package needs a token, because trusted publishing is configured on a package that already exists.
5. After the first release, move both registries to trusted publishing, then delete the registry tokens. On crates.io, add a trusted publisher to the crate: repository `hahunavth/hogtop`, workflow `release.yml`, environment `release`. On npm, add a GitHub Actions trusted publisher to the package with the same three values. Delete `CARGO_REGISTRY_TOKEN` and `NPM_TOKEN` from the environment.

The publish workflows use the token when its secret is set and use OIDC when it is not, so they keep working after step 5.

### When the setup is incomplete

- If the tap repository or `HOMEBREW_TAP_TOKEN` is missing, the Homebrew job fails and names the cause. The GitHub Release exists before the publish jobs start, and crates.io and npm publish in their own jobs, so they still succeed.
- If `CARGO_REGISTRY_TOKEN` is missing and the crate has no trusted publisher, the crates.io job fails. If `NPM_TOKEN` is missing and the package has no trusted publisher, the npm job fails.
