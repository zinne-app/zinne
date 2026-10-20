# Postman fixtures

All files are vendored unchanged and licensed Apache-2.0 (`LICENSE-APACHE-2.0`, the text from
postmanlabs/postman-collection-transformer's `LICENSE.md` at the commit below; newman's copy differs only in its appendix, and postmanlabs/postman-code-generators' `LICENSE.md` at `729819591582d94f0fec89e150335d54d6ce7a32` (SHA-256 `388c006827b95d71c14fefa8dbe5a345d2eab1d01a309af7e2392b0ca056fe9a`) only in its appendix's copyright year, 2017).
None of these files has a NOTICE file in its repository.

| File | Repository | Commit | Path | SHA-256 |
|---|---|---|---|---|
| `simplest.v1.json` | postmanlabs/postman-collection-transformer | `131e2580ffe37bfd8cf56ecf634ed4713e574e40` | `examples/v1.0.0/simplest.json` | `d0ed20c6ab2546cc38789735d0a979c8ba39d0a8d6c2566a7d1b2bf677e91cc6` |
| `bom-in-collection-file.postman_collection.json` | postmanlabs/newman | `8fbb2eb43860193344dcccec3f67ec62c77d80f9` | `test/integration/bom-and-encoding/bom-in-collection-file.postman_collection.json` | `036d1e59b2ab919c4134a77b23d030e311a9b26009a78092bcfd8ca1d433e461` |
| `utf16-le-encoding-in-env.postman_environment.json` | postmanlabs/newman | `8fbb2eb43860193344dcccec3f67ec62c77d80f9` | `test/integration/bom-and-encoding/utf16-le-encoding-in-env.postman_environment.json` | `7323bdbf807ad12dbe3cb22da80cd89408176a6c06002b1eb5fb3cd8168c7a4d` |
| `codegen-test-cases.v2.1.json` | postmanlabs/postman-code-generators | `729819591582d94f0fec89e150335d54d6ce7a32` | `codegens/curl/test/unit/fixtures/testcollection/collection.json` | `c7eeeea8d2c7bbdc814f6b03abee6e9a94806bdee0047e6a69853b116a7ccf53` |
| `nested-entities.v2.0.json` | postmanlabs/postman-collection-transformer | `131e2580ffe37bfd8cf56ecf634ed4713e574e40` | `examples/v2.0.0/nestedEntities.json` | `d8969136d61cc735de27e9a916ded5dd7d8df0cfcf665ba1eb2d117969b27b13` |
| `nested-entities.v2.1.json` | postmanlabs/postman-collection-transformer | `131e2580ffe37bfd8cf56ecf634ed4713e574e40` | `examples/v2.1.0/nestedEntities.json` | `b0cd4f3ac3a1db77bac4a64b6dd509a8ae1face0096639348c239c381b02c7dc` |
| `helpers.v2.1.json` | postmanlabs/postman-collection-transformer | `131e2580ffe37bfd8cf56ecf634ed4713e574e40` | `examples/v2.1.0/helpers.json` | `7913165d090b9e73c6650e0b23a3c3b87fb369704c92f77c90be97b2d47408c7` |
| `binary-upload.v2.1.json` | postmanlabs/postman-collection-transformer | `131e2580ffe37bfd8cf56ecf634ed4713e574e40` | `examples/v2.1.0/binary-upload.json` | `5f4a814bf1da4ed81002eb200316618fd60cd48376e1710f5ac242f0d53ea248` |

`LICENSE-APACHE-2.0` is postmanlabs/postman-collection-transformer `LICENSE.md` at `131e2580ffe37bfd8cf56ecf634ed4713e574e40` (SHA-256 `b411c9d814664c6869dee6efec4b070b4a8bad42a852de638e7643e9a0714afb`).

Hand-written fixtures added later are this project's own and say so here.

| File | Repository | Commit | Path | SHA-256 |
|---|---|---|---|---|
| `disabled-and-duplicates.postman_collection.json` | postmanlabs/newman | `8fbb2eb43860193344dcccec3f67ec62c77d80f9` | `test/integration/disabled-and-duplicate-variables/disabled-and-duplicates.postman_collection.json` | `2312cbcdfddcdff249f7d506958938f7fdb14e0fff0e18576ab7b1284c1a80c1` |
| `disabled-and-duplicates.postman_environment.json` | postmanlabs/newman | `8fbb2eb43860193344dcccec3f67ec62c77d80f9` | `test/integration/disabled-and-duplicate-variables/disabled-and-duplicates.postman_environment.json` | `d324c5d3580e203e8433258dd4afd63ca1c7dc5777c08947a75adb8c30dc246f` |
| `globals-env-data-files.postman_globals.json` | postmanlabs/newman | `8fbb2eb43860193344dcccec3f67ec62c77d80f9` | `test/integration/globals-env-data-files/globals-env-data-files.postman_globals.json` | `7b352e108f6b0cb14f2a86e357470c512a61fc0e7fc91e409d5a4a127511221e` |
| `globals-env-data-files.postman_environment.json` | postmanlabs/newman | `8fbb2eb43860193344dcccec3f67ec62c77d80f9` | `test/integration/globals-env-data-files/globals-env-data-files.postman_environment.json` | `9637722e2ce2122b7ec7c30c736a460bc7d74eeafd18e1cccf0f35c9e6d550ca` |

`disabled-and-duplicates.postman_collection.json` moved here from `crates/zinne-script/tests/fixtures/` (same bytes); zinne-script's `pm_api.rs` includes this copy.

`secrets.postman_environment.json` is hand-written for this project (this project's license, not Apache-2.0 from Postman); it has a `secret`-type value, secret-looking names and a disabled value.

`edge-cases.v2.1.json` is hand-written for this project (this project's license, not Apache-2.0 from Postman); it covers collection `apikey` auth and a literal `token` variable, a folder with `bearer` auth and scripts, inherited and `noauth` requests, `pm.sendRequest`/`pm.cookies.get`, a `graphql` body, formdata file parts with a missing and an array `src`, `{{$randomFirstName}}`, `protocolProfileBehavior`, a disabled `prerequest` event and a saved example.
