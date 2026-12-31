---
name: CritX Workflow — Hephaestus
description: Shared reading surfaces for the Workflow and CERT manuals.
colors:
  void: "#101216"
  surface: "#191d20"
  raised: "#26262f"
  ink: "#f5f7fa"
  muted-ink: "#bdb9c9"
  line: "#42414c"
  material-ink: "#edb58f"
  material-bright: "#ff914d"
  weave-first: "#e39a62"
  weave-middle: "#b99e80"
  weave-last: "#ffbd7d"
  light-void: "#ecebf0"
  light-surface: "#f5f3f7"
  light-raised: "#e4e1ea"
  light-ink: "#21222b"
  light-muted-ink: "#575364"
  light-line: "#c1bcc9"
  light-material-ink: "#744422"
  light-material-bright: "#8b481e"
typography:
  display:
    fontFamily: '"Space Grotesk", sans-serif'
    fontSize: "clamp(2rem, 3.5vw, 3.125rem)"
    lineHeight: 1.12
    letterSpacing: "-.025em"
  body:
    fontFamily: '"Exo 2", sans-serif'
    fontSize: "1rem"
    fontWeight: 400
    lineHeight: 1.7
  code:
    fontFamily: '"Terminess Nerd Font Mono", "Terminus", "Terminus (TTF)", ui-monospace, "DejaVu Sans Mono", monospace'
    fontSize: ".875rem"
    lineHeight: 1.65
rounded:
  control: "3px"
  panel: "6px"
spacing:
  control-inset: ".6rem .85rem"
  code-inset: "1rem 1.25rem"
components:
  control:
    backgroundColor: "{colors.void}"
    textColor: "{colors.ink}"
    rounded: "{rounded.control}"
    padding: "{spacing.control-inset}"
  code-block:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.ink}"
    rounded: "{rounded.panel}"
    padding: "{spacing.code-inset}"
---

# Reading a Workflow manual

## Overview

Hephaestus is the release identity: keep the release name in the masthead and illustrated opening, and place version numbers in the footer. The default theme pairs warm copper with Mineral planes, using Space Grotesk for headings and Exo 2 for body text; keep links underlined and keyboard focus visible. Render the animated mark where motion is permitted and the static artwork when reduced motion is selected.

Align prose, commands and illustrations on one left edge. Give each example project its own illustration. Place source downloads, notices and provenance in the footer.

## Guide structure

Choose the opening by page purpose. Explain a method through the engineering decision it informs, the inputs it needs and the way Workflow implements it. In a procedure, give the reader a starting state, numbered actions and observable results. In a reference, lead with the operation or contract. A project story can open with an incident.

Give new projects a route from the first requirement to a baseline. For existing projects, show how to select the relevant revision and recover prior evidence. Bring both routes together at the first shared operation. Keep the assurance commands with assurance-driven development and point to CERT where the reader needs an independent check.

A reader who skips a worked example should still know what to do in their own repository. Use examples to isolate an important distinction, such as a test that passes without exercising the required interface.

[Navigation and identity](docs/identity.toml), [shared templates](docs/templates/), and [reading styles](docs/assets/) belong to the manual, while [shell resources](crates/critx-regen/assets/documentation-ui/) carry the font and icon notices. CERT can select this shared shell with its own identity.

The [adapter](crates/critx-regen/src/main.rs) reads the consumer's `--source` and accepts a distinct, non-nested Workflow `docs` directory as `--shared-source`. CERT owns its content, identity, release art, routes, version statements and examination results. Share `base.html`, `page.html`, layout, reading controls and source inspection; fix shared behavior once and check both mounts. The [documentation parser](crates/critx-regen/src/documentation.rs) resolves identity and navigation; the [site adapter](crates/critx-regen/src/site.rs) prepares the native ReGen site. Review Studio, the dashboard and standalone reports have separate surfaces.

## Colors

The values above describe Workflow. Within [documentation-ui](crates/critx-regen/assets/documentation-ui/), `brand-tokens.css` defines Mineral planes and reading ink; `release-identities.css` binds material, interaction, diagram and outcome roles. Use `identity-tokens.json` and [the color check](check_identity_colours.py) to compare built output. Select `theme` in the consumer identity rather than copying color overrides into page content.

| Context | Material ink, dark / light | Bright point, dark / light | Weave, light |
| --- | --- | --- | --- |
| `hephaestus` | `#edb58f` / `#744422` | `#ff914d` / `#8b481e` | `#8b481e`, `#8a6b4e`, `#a3632d` |
| `ares` (CERT) | `#c4dbe9` / `#31526d` | `#74b9f4` / `#316180` | `#316180`, `#52738b`, `#226f9b` |

Material ink marks position, open disclosures and focus. Use the bright point for the primary action, with on-bright text; hover takes the last weave color in dark mode and material ink in light mode. Native diagram chrome inherits the `--rgd-*` roles. Keep semantic outcomes separate: `--rgs-held`, `--rgs-refused` and `--rgs-failed` need an explicit word and mark. Color cannot convey acceptance.

For both identities, mix section or context ink into the surface at 5% in dark mode and 14% in light mode. The stronger light tint separates the selected item from the page background. Pair the fill with an inset outline on the current page and checked domain, a marker on the section rail, or the open disclosure arrow.

## Typography

`type-set.css` supplies local heading and body faces. ReGen supplies Terminess for commands, identifiers and machine text. Preserve exact spelling, selectable text, scaling and font notices. Section headings use `clamp(1.5rem, 2.4vw, 2rem)` at 1.25 line height; lead text uses 1.25rem at 1.5, dropping to 1.125rem on small screens.

The masthead pairs the 36px corporate home link with a separate manual home link, release artwork, 1.3125rem release name and product label. Render a release exponent as selectable `sup` text. The overview pairs the illustrated mark with the product title (`clamp(2rem, 7cqi, 3.5rem)`) and release name below. Reserve numbers for `[[versions]]` in the footer except where a command or compatibility statement needs a version.

Use the [original CritX artwork](crates/critx-regen/assets/documentation-ui/NOTICE.txt) for the corporate link: `r1.svg` on dark surfaces and `r1-paper.svg` on light surfaces and in print. In forced colors, match the system palette rather than the reading preference. Workflow selects `hephaestus-favicon.svg` in its identity. Mounts without a `favicon_asset` use the shared `r1-tile.svg`.

## Layout

[workflow.css](docs/assets/workflow.css) caps the shell at 1520px. At 1180px and above, place a 15.75rem guide list and a 13rem section rail on either side of the article. From 761px through 1179px, move **On this page** above the article. At 760px and below, stack both disclosures above the article and stack the pager links. Keep ordinary text within 65ch. Diagrams and project lists use the available column; surrounding prose stays within 72ch. Scroll wide code and tables locally.

Use a single static SVG for a conceptual diagram. Keep the inspector for GSN arguments and the project tools for exploring source records. Each interactive figure keeps its controls and selected details inside a stable viewport. Show the subject and details side by side on wide screens and stack them on a phone. Keep a text reading available without motion or a pointer.

## Elevation & Depth

Use solid reading planes and thin rules. Keep the woven strands in the overview plate, seams at section boundaries and etched cuts outside the text. Preserve plain separators and mono artwork for print and forced colors. Keep decorative motion out of body copy.

## Shapes

Use the control and panel radii above. Preserve supplied artwork and Carbon geometry; the adapter assembles local styles, masks, symbols and fonts. Keep `manifest.json`, the resource notices and licenses with those assets. A matching digest does not grant usage rights.

## Components

- [Navigation](docs/templates/base.html) groups task titles in `[[nav_group]]` and `[[nav]]`. Mark `aria-current="page"` with a 1px inset outline and `aria-current="location"` in **On this page** with a 2px inset line along the rail. Use section ink for both. Keep the weight and variable font axis at 500 in every state so labels retain their width. Underline the selection in forced colors. `/` focuses the guide title filter outside editable fields and Escape clears it. Preserve the skip link, native disclosures and previous, next or parent link.
- [Reading options](docs/assets/reading-theme.js): start dark. Offer light and device appearance, more space, hidden navigation, artwork motion and reset. Store choices only in the tab; storage failure must leave the page readable. [workflow.js](docs/assets/workflow.js) pauses artwork out of view or in a hidden tab. Reduced motion and forced colors override the motion choice.
- [Page content](docs/templates/page.html): use the shell's native points, project illustrations, notes and disclosures. Keep each project's data tied to its supplied records; distinguish a scripted judgment from a live act.
- Inspection: use native `regen-diagram` books for selectable relationships. Pass theme roles through the shell rather than styling renderer internals. Keep exact keys and source links reachable from [structured views](docs/assets/structured-docs.css). Filtering or following a relationship changes the view, never the finding.
- Page end: keep **Source and release details** separate from **Exact page source**. The download and SHA-256 describe the authored Markdown, not the rendered HTML. The footer links the related manual, notices and versions.

## Do's and Don'ts

Check the installed result with a pointer and a keyboard at desktop and phone widths. Preserve 44px button targets and the 2px focus outline with 4px offset. Exercise filter recovery, section navigation, reduced motion and source access. Distinguish a source rule from an observed browser result.

Generate the manual outside the source tree: the package writer binds selected files in its inventory, and generating a manual performs no deployment.
