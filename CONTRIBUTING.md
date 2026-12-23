# Contributing to Atelier

Thank you for helping make Atelier better!

Atelier is an independent editor built from the source code of
[Zed](https://github.com/zed-industries/zed). Contributions to this repository
go to Atelier only; they are not sent upstream to Zed Industries.

## Before you start

- **Open an issue first** for anything larger than a bug fix, so we can agree on
  the approach before you write code.
- **Read the design documents** in [`atelier/docs/specs`](atelier/docs/specs)
  when your change touches the DevOps panel, the launcher or the rebranding.
- **Keep each PR about one thing.** Unrelated fixes and refactorings go in
  their own PR.

## Building and testing

You do not have to compile anything on your computer:

- Push a branch named `feat/...`, `fix/...` or `ci/...`, or open a pull request.
- The [Atelier checks](.github/workflows/atelier_checks.yml) run on GitHub:
  formatting, clippy and tests of `atelier_dashboard` and of every crate you
  changed, plus the shell scripts.

To build locally anyway, everything goes through `just` (run `just --list` for
the full list):

1. `just deps` creates the build container (once).
2. `just check` compiles the dashboard crate quickly.
3. `just test` runs the unit tests of the Atelier crates.
4. `just clippy` and `just fmt` keep the code clean.
5. `just build` produces the release build, then `just install` installs it.

Test your change by hand before opening a PR when you can. For visual changes,
attach screenshots or a short video.

## Publishing a release

1. Open the [Atelier release](https://github.com/WhiteMuush/Atelier/actions/workflows/atelier_release.yml)
   workflow and click **Run workflow** on `main`.
2. Leave the version empty to use the date of today, for example
   `atelier-2026.12.31`.
3. GitHub builds the archive, starts it once, then creates the tag and the
   release. `atelier-update` finds it from there.

Pushing a tag `atelier-*` does the same. Untick **Publish** to only get the
archive as a workflow artifact.

## Code from Zed

Most of the code base comes from Zed. Keep its copyright notices, and keep the
license of each crate as it is.

Code that is not specific to Atelier (a bug that also exists in Zed, for
example) is better fixed upstream in Zed first.

## License

By contributing, you agree that your contribution is licensed under
[GPL-3.0-or-later](LICENSE-GPL), or under [Apache-2.0](LICENSE-APACHE) for the
crates marked as such. No contributor license agreement is required.
