# Hosted release fixtures

Source: ReGen `cb21c76`, `ci/tests/contract/`. Hash the original file bytes, including the final LF. The inventory preserves the inventory writer's key order and two-space indentation. The other three files are compact UTF-8 JSON with sorted keys. The release body's inventory line has no trailing newline.

| File | SHA-256 |
| --- | --- |
| `inventory.json` | `c72b7274585317536c692d01eb7c06b225dd74a36297b2a0b1ab54ddf62b5839` |
| `destination.json` | `3035b077fe5c6d0067dad88d1b855ff80d019f30ec7f1552b9dd92a93fbeacc7` |
| `first-publish.json` | `48b90216d4e13b133cb665010e8bae837ef0dad034e91226b145a3889a123e35` |
| `partial-resume.json` | `110bcb8b3c8be49f3790175461731fba841791fe8d8559b5b865a8f61ac4212c` |

The transport test uses `contract-workflow.yml` from the same commit and the seven input files in `contract-payloads.tar.gz`, from that commit's `Fixture.sealed_files` for the inventory's commit. Each file has the length and SHA-256 in `inventory.json`. The fixture effect and fences are wire inputs, not evidence that a ledger issued those claims.
