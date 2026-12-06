//! Accessibility-tree and label-focus pins for the scrubber's year markers (#103).

#![forbid(unsafe_code)]
use crate::scrubber_probe_tests::{probe_harness, settle};

/// A year marker's floating label pill: the parent of the four-digit year text inside
/// `year_key`'s subtree.
fn pill_rect(rt: &rune::Runtime<crate::Gallery>, year_key: &str) -> [f32; 4] {
    let elements = rt.elements();
    let year = elements
        .iter()
        .find(|e| e.key.as_deref() == Some(year_key))
        .unwrap_or_else(|| panic!("{year_key} mounted"));
    let text = elements
        .iter()
        .find(|e| {
            e.path.starts_with(&(year.path.clone() + "/"))
                && e.text
                    .as_deref()
                    .is_some_and(|t| t.len() == 4 && t.bytes().all(|b| b.is_ascii_digit()))
        })
        .expect("year label text");
    let pill_path = text.path.rsplit_once('/').expect("pill parent").0;
    elements.iter().find(|e| e.path == pill_path).expect("pill rect").rect
}

fn a11y_nodes(tree: &serde_json::Value) -> Vec<&serde_json::Value> {
    fn walk<'a>(v: &'a serde_json::Value, out: &mut Vec<&'a serde_json::Value>) {
        out.push(v);
        for kid in v
            .get("children")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
        {
            walk(kid, out);
        }
    }
    let mut out = Vec::new();
    walk(tree, &mut out);
    out
}

/// The year label wrapper is `a11y_hidden`, so the tree carries exactly one button per year
/// (`Jump to …`, keyed `scrubber-year-*`) and no bare four-digit year from the visual pill.
/// Without the hidden wrapper each year appears again as a button plus a label with the bare
/// year (mutation-verified), which a screen reader would announce twice.
#[test]
fn a11y_tree_has_one_jump_button_per_year_and_no_visual_pill_text() {
    let mut rt = probe_harness();
    let (x, y) = rt.find("scrubber").expect("scrubber mounted");
    rt.pointer_move(x, y);
    settle(&mut rt);
    assert!(rt.state.scroll.active(), "ticks are above the a11y opacity floor");

    let tree = rt.accessibility_json();
    let nodes = a11y_nodes(&tree);
    let mut years = 0;
    for node in &nodes {
        let role = node.get("role").and_then(serde_json::Value::as_str).unwrap_or("");
        let name = node.get("name").and_then(serde_json::Value::as_str).unwrap_or("");
        let key = node.get("key").and_then(serde_json::Value::as_str).unwrap_or("");
        if name.starts_with("Jump to ") {
            assert_eq!(role, "button", "a jump control is a button: {node}");
            assert!(
                key.starts_with("scrubber-year-"),
                "only the keyed year ticks expose a jump control: {node}"
            );
            years += 1;
        } else if name.len() == 4 && name.bytes().all(|b| b.is_ascii_digit()) {
            panic!("bare year {name:?} ({role}) leaked from the visual pill: {node}");
        }
    }
    assert!(years >= 2, "years visible in the tree: {years}");
}

/// A year label is part of its button: clicking the expanded pill seeks and focuses the year
/// marker like a click on its 24 px target (upstream's `<button>` default).
#[test]
fn clicking_an_expanded_year_pill_focuses_its_year_button() {
    let mut rt = probe_harness();
    let (x, y) = rt.find("scrubber").expect("scrubber mounted");
    rt.pointer_move(x, y);
    settle(&mut rt);
    assert!(rt.state.scroll.active(), "the rail expands before the pill is hit");

    let pill = pill_rect(&rt, "scrubber-year-2025");
    let (px, py) = (pill[0] + pill[2] / 2.0, pill[1] + pill[3] / 2.0);
    rt.pointer_move(px, py);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.scroll.active(), "the label keeps the rail active");
    rt.pointer_down(px, py);
    rt.pointer_move(px + 1.0, py);
    rt.pointer_up(px + 1.0, py);
    settle(&mut rt);

    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("scrubber-year-2025") && e.focused),
        "a label click focuses the year button, like clicking its 24 px target"
    );
}
