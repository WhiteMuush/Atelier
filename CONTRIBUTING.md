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

Everything goes through `just` (run `just --list` for the full list):

1. `just deps` creates the build container (once).
2. `just check` compiles the dashboard crate quickly.
3. `just test` runs the unit tests of the Atelier crates.
4. `just clippy` and `just fmt` keep the code clean.
5. `just build` produces the release build, then `just install` installs it.

Build and run Atelier locally, then test your change by hand before opening a
PR. For visual changes, attach screenshots or a short video.

## Code from Zed

Most of the code base comes from Zed. Keep its copyright notices, and keep the
license of each crate as it is.

Code that is not specific to Atelier (a bug that also exists in Zed, for
example) is better fixed upstream in Zed first.

## License

By contributing, you agree that your contribution is licensed under
[GPL-3.0-or-later](LICENSE-GPL), or under [Apache-2.0](LICENSE-APACHE) for the
crates marked as such. No contributor license agreement is required.
