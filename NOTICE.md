# Workflow notices

Copyright © 2026 Jan Toennemann <jt@critx.ai>

The licensor and sole copyright owner of the first-party work is Jan Toennemann <jt@critx.ai>.

Except for the portions identified below, the Workflow workspace crates are licensed under the [Sustainable Use License 1.0](LICENSE) (SUL-1.0). No trademark rights are granted. This repository includes first-party example harnesses and documentation artwork alongside the third-party example excerpts identified below.

The [CritX brand identity and assets](crates/critx-regen/assets/documentation-ui/NOTICE.txt) are separate. The code licenses do not cover the CritX symbol, its paper variant or the site icon.

[Cargo.lock](Cargo.lock) identifies the selected dependency versions. [Foundation](https://github.com/CritX-AI/CritX-Foundation) supplies `critx-wire` and `critx-protocol` (0.4.0, SUL-1.0). [CERT](https://github.com/CritX-AI/CritX-CERT) supplies the examination library (0.3.0, SUL-1.0). [ReGen](https://github.com/CritX-AI/ReGen) code is Apache-2.0; `regen-render` 2.2.0 declares `Apache-2.0 AND OFL-1.1` for the code and bundled fonts. The `regen-vendor-` forks of `granit-parser`, `serde-saphyr`, `html5ever`, `markup5ever`, `pest`, `pest-derive`, `pest-generator` and `pest-meta` retain MIT OR Apache-2.0; `regen-vendor-tera` retains MIT.

The following ReGen adaptations keep their Apache-2.0 headers:

- In `crates/critx-review`: `src/studio/acp.rs`, `src/studio/http.rs`, `src/studio/presets.rs`, `src/studio/studio.js`, `src/regen/studio_elements.rs`, `src/regen/studio_elements_tests.rs` and `tests/fixtures/review_studio_agent.py`.
- In `crates/critx-workflow`: `src/release_signing.rs`, `src/release_signing/native.rs`, `src/release_signing/openpgp.rs`, `src/release_signing/profile.rs` and `tests/release_signing.rs`.
- Outside the crates: `ci/lint-sites.py` and `fuzz/run.py`.

Other third-party material:

- The [project guide](examples/projects/README.md) and notices in the [project corpus](examples/projects/corpus/), [assurance case](examples/assurance-case/NOTICE), and [delivery packet](examples/packet/excerpt/) identify sources and terms. ReGen, NASA cFE, NASA F Prime, and Eclipse S-CORE and its persistency component use Apache-2.0. The Isolette examples reference INSPECTA models (BSD-3-Clause) without distributing the model files. The examples have no affiliation with or endorsement from these projects.
- The `critx-vendor-duroxide-pg` 0.1.35-critx.1 package contains the [duroxide-pg 0.1.35](vendor/duroxide-pg-0.1.35/LICENSE) PostgreSQL provider (MIT). Its [provenance](vendor/duroxide-pg-0.1.35/CRITX-PROVENANCE.json) identifies the upstream archive and Cargo feature adjustment.
- Portions of the context store retain the [Integrations MIT license](crates/critx-context/LICENSE.integrations); the [source mapping](crates/critx-context/source-provenance.json) identifies those portions.
- The review skin carries [font, CSS and view notices](crates/critx-regen/assets/review-ui/licenses/), including Space Grotesk and Exo 2 (SIL OFL), Basecoat, Tailwind CSS and PostCSS (MIT) and ReGen view material (Apache-2.0). The manual's [Carbon icons](crates/critx-regen/assets/documentation-ui/carbon/LICENSE.txt) retain their Apache-2.0 license.
- The generated manual ships Terminess Nerd Font Mono. Its SIL Open Font License and the Nerd Fonts glyph licences are in `fonts/<sha256>/terminess-OFL.txt` and `companion-fonts-NOTICES.txt` beside the font.
- Third-party crates retain their own license terms and copyright notices. The [supplemental texts](licenses/supplemental/) accompany dependencies whose archives omit legal files. A binary distribution must carry the notices for the components actually compiled and bundled.

## Native replay sample

The checkout's [`native-sample.tar.xz`](crates/critx-runners/catalog/fixtures/native-sample.tar.xz) ships these third-party sources under `source/vendor/`. Each crate retains its own license texts and notices.

| Crate | Version | Declared license | License files in the crate directory |
| --- | --- | --- | --- |
| bitflags | 2.13.2 | MIT OR Apache-2.0 | LICENSE-APACHE, LICENSE-MIT |
| errno | 0.3.14 | MIT OR Apache-2.0 | LICENSE-APACHE, LICENSE-MIT |
| libc | 0.2.191 | MIT OR Apache-2.0 | LICENSE-APACHE, LICENSE-MIT |
| linux-raw-sys | 0.12.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | LICENSE-APACHE, LICENSE-Apache-2.0_WITH_LLVM-exception, LICENSE-MIT |
| rustix | 1.1.6 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | LICENSE-APACHE, LICENSE-Apache-2.0_WITH_LLVM-exception, LICENSE-MIT |
| windows-link | 0.2.1 | MIT OR Apache-2.0 | license-apache-2.0, license-mit |
| windows-sys | 0.61.2 | MIT OR Apache-2.0 | license-apache-2.0, license-mit |
