# Generated contracts

The public Rust types generate `client.schema.json`, `request.schema.json`, `row.schema.json`, `error.schema.json` and `error-report.schema.json`, the error a language layer reads from the general call: its code, family, class and message, the backend's HTTP status, and a kept-only filter's failed rows. `Settings::from_json` admits client settings; `Request::from_json` admits calls. The engine's `Code` registry generates every error name, ABI integer, family and record flag in `contract.json`.

The settings schema includes backend, model, address, secret, batch and bounded retry settings. A request holds its tagged question, optional name and records. The row schema describes each function's typed answer and optional metadata. The [public service guide](../docs/surfaces/service.md) describes the surface conventions.

`operations.json` is what `{"operation": "describe"}` lists for each operation: the schema of its whole request, `operation` included, and of each result. `ask` gives rows; `route` gives rows that name the backend that answered; `experiment` gives one experiment report; `audit` gives one graded run or fit report; `usage` gives a client's running totals; `toolbox` reads a question set from its saved JSON text or writes named questions, and gives both, or with `select` gives one question of the function and enum words a language asks for, refused in the same words in every language; `question` gives one question as the library admits it; `labels` gives the label lines for a question's reviewed answers.

`layer-sites.json` is what `describe` lists under `layer_sites`: each case a language layer refuses about a value it holds and the library also refuses, with its code. A layer names the site to `thinkthen_general_error`, and the library words it; `scripts/thin-layer-check` reads this file.

`abi.json` and the generated headers describe native exports and ownership. `thinkthen_code_family` exposes the registry's family as a process-lifetime NUL-terminated UTF-8 string. It returns NULL for unknown values, including zero; callers never free it. Existing code names and integer values remain unchanged.

Run `scripts/contract-regenerate` through a build job to regenerate these files; it prints the change as a patch. `scripts/contract-schema-check` compares generated output and checks documented code names, and `scripts/contract-version-check` fails when an existing schema field, export or code changed or went away without a new interface major version. No contract fixture resolves outside network resources.
