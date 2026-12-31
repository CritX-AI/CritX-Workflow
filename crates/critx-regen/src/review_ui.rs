//! Exact package-local review resources, including original provenance and notices.
//! These trusted authored bytes are not selected by evidence or fetched at runtime.
//! Their inclusion grants neither artwork rights nor publication authority.

/// Shared CSS, with the original licensed font bytes embedded.
pub const THEME: &str = include_str!("../assets/review-ui/theme.css");
/// Original font license closure for standalone artifacts embedding THEME.
pub const FONT_LICENSES: &str = concat!(
    "\n/* Original font licenses.\n",
    include_str!("../assets/review-ui/licenses/space-grotesk-OFL.txt"),
    "\n",
    include_str!("../assets/review-ui/licenses/exo-2-OFL.txt"),
    "\n*/\n",
);
/// Classic-script projection of ReGen's view-tailoring component.
pub const VIEW_TAILORING: &str = include_str!("../assets/review-ui/view-tailoring.js");
/// Owner-supplied corporate mark.
pub const CORPORATE: &str = include_str!("../assets/documentation-ui/r1.svg");
/// Animated Hephaestus mark.
pub const HEPHAESTUS_ANIMATED: &str = include_str!("../assets/review-ui/hephaestus-animated.svg");
/// Static Hephaestus mark.
pub const HEPHAESTUS_STATIC: &str = include_str!("../assets/review-ui/hephaestus-static.svg");
/// Monochrome Hephaestus mark.
pub const HEPHAESTUS_MONO: &str = include_str!("../assets/review-ui/hephaestus-mono.svg");
/// Animated Ares inverse mark.
pub const ARES_ANIMATED: &str = include_str!("../assets/review-ui/ares-inverse-animated.svg");
/// Static Ares inverse mark.
pub const ARES_STATIC: &str = include_str!("../assets/review-ui/ares-inverse-static.svg");
/// Monochrome Ares inverse mark.
pub const ARES_MONO: &str = include_str!("../assets/review-ui/ares-inverse-mono.svg");
/// Original immutable capture provenance and output inventory. This historical
/// record is not a current-byte inventory for locally maintained assistance.
pub const MANIFEST: &str = include_str!("../assets/review-ui/manifest.json");
/// Resource notice; complete licenses accompany the package.
pub const NOTICE: &str = include_str!("../assets/review-ui/NOTICE.txt");
