#![cfg(feature = "render")]
use critx_review::templates::*;
#[test]
fn page_and_studio_blocks_escape_authored_html_and_keep_unplaced_notes() {
    let markdown = "Draft <b>raw</b> ![image](https://example.invalid/remote.jpg)";
    let notes = [Note {
        id: "missing",
        kind: "finding",
        severity: "major",
        origin: "Reader",
        markdown: "Text changed.",
        location: Location::Unplaced("No current anchor"),
    }];
    let h = render(
        &Page {
            title: "Draft",
            provenance: "Review",
            markdown,
            notes: &notes,
        },
        &regen_core::NeverCancel,
    )
    .unwrap();
    assert!(h.contains("No current anchor"));
    assert!(h.contains("Text changed."));
    assert!(!h.contains("<b>raw</b>"));
    let mut html = String::new();
    render_blocks(markdown, &regen_core::NeverCancel, |b| {
        html.push_str(&b.html)
    })
    .unwrap();
    assert!(html.contains("&lt;b&gt;"));
    assert!(!html.contains("<img"));
}
