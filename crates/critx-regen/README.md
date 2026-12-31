# critx-regen

`critx-regen` 0.2.0 bridges CritX Workflow to ReGen 2.2.0 for requirement-set importing, database and transformation mappings, and offline manual and project-workbench publishing.

## Features

Default features are empty so library consumers import requirement sets (Markdown, ReqIF, reStructuredText/Sphinx-Needs, and SysML v2 via `critx_regen::requirements`) without pulling in HTML templates or a preview server.

| Feature | Provided capability |
| --- | --- |
| default (empty) | Pure requirement-set importer (`requirements`) on `regen-core` and `regen-formats` `2.2.0`. |
| `render` | Documentation adapter (`site`, `documentation`, `showcase`, `example_chain`, `review_ui`, `yaml_value`) and the `critx-regen` publisher and verifier binary. |
| `dev` | Enables `render` plus the local loopback live-preview server (`regen-dev`). |
| `database` | Optional `regen-db` adapter (`database`). |
| `transformation` | Optional `regen-build` / `regen-db` transformation mappings (`transformation`). |
| `historical-reproduction` | Read-only reproduction of frozen pre-release glossary bytes (`render`). |

## Publish and verify offline manuals

Build the Workflow manual into a fresh directory outside the checkout following [docs/README.md](../../docs/README.md). To build the sibling CritX CERT manual on the shared suite shell from the CERT repository, supply the Workflow example corpus:

```sh
critx-regen --suite-shell --source docs --artifact-root . --atlas-root ../critx-workflow/examples/projects/corpus --offline --output ../cert-manual
```

`--suite-shell` uses the templates, reading assets, glossary, and notices embedded in this build (any source copies must match the embedded bytes), while CERT supplies its own identity (`ares`), artwork, pages, and catalog. When iterating on shared shell templates or styles, replace `--suite-shell` with `--shared-source PATH_TO_DOCS --glossary PATH_TO_GLOSSARY_JSON`.

To embed an interactive GSN argument figure after the prose in `content/en/pages/product-case.md` (slug `product-case`), pass `--case-book FILE` with a `regen.diagram/1` book (up to 1 MiB) containing `assurance_case` views (extract the `book` member from `critx-workflow assurance-case-project assurance-case.json` or use ReGen's `diagram-data.json`). The publisher keeps the authored Markdown download intact and binds the book at `inputs/case-book.json` under the mount.

Verify a built manual offline against `regen-manifest.json` and its authored sources (add `--peer-root` and `--peer-source` to verify cross-manual links between Workflow and CERT):

```sh
critx-regen verify --root MANUAL --source DOCS
critx-regen verify --root ../workflow-manual --source docs --peer-root ../cert-manual --peer-source ../critx-cert/docs
```

## Outputs, diagnostics, and notices

Generation prints the rendered page count and output directory; `verify` prints one structured JSON report. Ambiguous glossary terms remain unmarked with a warning on stderr, and `regen-manifest.json` records per-page entry counts under `glossary.diagnostics`. Exit `0` denotes completion, `1` denotes a build, verification, or output failure, and `2` denotes invalid usage; after a failed write, inspect the target path and build into a fresh directory.

See [NOTICE.md](../../NOTICE.md) for bundled fonts, artwork, and third-party libraries, and [examples/projects/README.md](../../examples/projects/README.md) for the pinned example corpus and recorded conversion chains.
