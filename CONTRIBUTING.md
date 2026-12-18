# Contributing to Zinne

Thanks for helping. Bug reports, fixes and features are all welcome. For anything bigger than a small fix, open an issue first so we can agree on the approach before you spend time on it.

## Before you open a pull request

CI runs these on Linux and macOS, so run them locally first:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Building on Linux needs a few system packages; the README lists them under "Linux".

Tests that press keys should use `secondary-` (⌘ on macOS, Ctrl elsewhere) rather than `cmd-` or `ctrl-`, unless the shortcut really differs between the two.

## Licensing of contributions

Your contribution is licensed under the license of the part you change:

- `crates/zinne-app` and `crates/zinne-cli`: GPL-3.0-or-later ([`LICENSE-GPL`](LICENSE-GPL)).
- Every other crate under `crates/`: MIT OR Apache-2.0 ([`LICENSE-MIT`](LICENSE-MIT), [`LICENSE-APACHE`](LICENSE-APACHE)).
- `vendor/`: Apache-2.0, as published upstream; see [`vendor/README.md`](vendor/README.md).

You keep the copyright in your work. There is no contributor license agreement.

## Sign off your commits (DCO)

Every commit in a pull request must be signed off, to certify that you wrote it or otherwise have the right to submit it under the license above. That is what the [Developer Certificate of Origin](https://developercertificate.org/) below says.

Sign off by committing with `-s`:

```sh
git commit -s -m "fix: keep the cursor when the response reloads"
```

This adds a line with the name and email from your git config:

```
Signed-off-by: Your Name <you@example.com>
```

Use your real name or a name you are known by, and an email you can be reached at. A GitHub noreply address is fine.

Forgot? Add it to the last commit with `git commit --amend -s --no-edit`, or to every commit on your branch with `git rebase --signoff main`, then force-push your branch.

### Developer Certificate of Origin

```
Developer Certificate of Origin
Version 1.1

Copyright (C) 2004, 2006 The Linux Foundation and its contributors.

Everyone is permitted to copy and distribute verbatim copies of this
license document, but changing it is not allowed.


Developer's Certificate of Origin 1.1

By making a contribution to this project, I certify that:

(a) The contribution was created in whole or in part by me and I
    have the right to submit it under the open source license
    indicated in the file; or

(b) The contribution is based upon previous work that, to the best
    of my knowledge, is covered under an appropriate open source
    license and I have the right under that license to submit that
    work with modifications, whether created in whole or in part
    by me, under the same open source license (unless I am
    permitted to submit under a different license), as indicated
    in the file; or

(c) The contribution was provided directly to me by some other
    person who certified (a), (b) or (c) and I have not modified
    it.

(d) I understand and agree that this project and the contribution
    are public and that a record of the contribution (including all
    personal information I submit with it, including my sign-off) is
    maintained indefinitely and may be redistributed consistent with
    this project or the open source license(s) involved.
```
