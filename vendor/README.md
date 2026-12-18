# Vendored crates

These are copies of two crates from [gpui-kit](https://github.com/longbridge/gpui-kit), by Longbridge, taken from crates.io at version 0.7.3. They're licensed under Apache-2.0 (see the `LICENSE-APACHE` file in each folder), not under this project's MIT/Apache-2.0 dual license. The root `Cargo.toml` uses them in place of the crates.io releases through `[patch.crates-io]`.

They're vendored for three small changes. Each changed file says so at the top, and each change is marked with a `Zinne patch` comment. All other files are as published.

| File | Change |
|---|---|
| `gpui-base/src/input/base/kind.rs` | Adds `InputModeExtras`, which holds a single-line input's text decorations. |
| `gpui-base/src/input/editor/decorations.rs` | Adds `InputState::set_text_decorations`, so the URL field can colour its `{{vars}}` and `:params`. Upstream only lets the multi-line editor create text decorations. |
| `gpui-component/src/menu/popup_menu.rs` | On a highlighted menu row, the keyboard shortcut takes the row's text colour; its usual muted grey is too faint on the accent. |

To check that nothing else differs, download the published crates and compare them:

```sh
curl -sL https://static.crates.io/crates/gpui-base/gpui-base-0.7.3.crate | tar xz
curl -sL https://static.crates.io/crates/gpui-component/gpui-component-0.7.3.crate | tar xz
diff -r gpui-base-0.7.3 vendor/gpui-base
diff -r gpui-component-0.7.3 vendor/gpui-component
```

Apart from the files above, `diff` reports only `.cargo_vcs_info.json` and `Cargo.lock`, which the published crates include and this copy leaves out.

When gpui-kit offers these features upstream, drop the patches and the `[patch.crates-io]` entries.
