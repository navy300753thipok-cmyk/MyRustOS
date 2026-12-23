# QuickJS-ng 0.18.0

The JavaScript engine of our NetSurf port (`third_party/netsurf`). Unchanged files of the release archive:

| File | From |
|---|---|
| `quickjs-amalgam.c`, `quickjs.h` | `quickjs-amalgam.zip` of https://github.com/quickjs-ng/quickjs/releases/tag/v0.18.0, SHA-256 `6c05066a6b62b483e2ba0f83d7a16688c6958182b214bfd693529434cef84a9e` |

`third_party/netsurf/myos/js_myos.c` includes the `.c` file, so our own code can reach its private symbols and proxies.
Licence: MIT, the text is at the start of `quickjs-amalgam.c`.
