//! Hyphenation: pattern tables, the discretionary it inserts, TFM re-setting
//! of a ligature and XeTeX reshaping.
//!
//! This file is the `hyphen` feature's contract; `par.rs` is the breaker
//! itself and runs in both builds.

#![cfg(feature = "hyphen")]

use prelum_box::{Dimensions, Glue, Node, Order, Scaled};
use prelum_font_tfm::Tfm;
use prelum_hyphen::Hyphenation;
use prelum_par::{break_lines, break_paragraph, Hyphenator, Params, Shape};

/// One point.
const PT: Scaled = 65_536;

/// A word: one glyph of the given width in points.
fn word(points: i64) -> Node {
    Node::glyph(
        0,
        0,
        Dimensions::new((points * i64::from(PT)) as Scaled, 0, 0),
    )
}

fn glue(points: i64, stretch: i64, shrink: i64) -> Node {
    Node::glue(Glue::new(
        (points * i64::from(PT)) as Scaled,
        (stretch * i64::from(PT)) as Scaled,
        (shrink * i64::from(PT)) as Scaled,
    ))
}

/// Plain's paragraph parameters, with a given \hsize in points.
fn params(points: i64) -> Params {
    Params {
        width: (points * i64::from(PT)) as Scaled,
        par_fillskip: Glue::new(0, PT, 0).with_stretch_order(Order::Fil),
        left_skip: Glue::default(),
        right_skip: Glue::default(),
        pretolerance: 100,
        tolerance: 200,
        line_penalty: 10,
        hyphen_penalty: 50,
        ex_hyphen_penalty: 50,
        adj_demerits: 10_000,
        double_hyphen_demerits: 10_000,
        final_hyphen_demerits: 5_000,
        emergency_stretch: 0,
    }
}

// ----------------------------------------------------------------
// Hyphenation
// ----------------------------------------------------------------

/// A table that breaks "aaaa" after the second letter.
fn aaaa() -> Hyphenation {
    let mut h = Hyphenation::new();
    h.insert_pattern(0, b"aa", &[0, 1, 0]).expect("a pattern");
    h
}

fn hyphenator<'a>(table: &'a Hyphenation, lccode: &'a [u8; 256]) -> Hyphenator<'a> {
    let mut hyphen = Dimensions::new(10 * PT, 0, 0);
    hyphen.width = 10 * PT;
    Hyphenator {
        table,
        lccode,
        language: 0,
        left: 1,
        right: 1,
        hyphen: Node::glyph(0, b'-'.into(), hyphen),
        metrics: None,
    }
}

#[test]
fn rule_success_hyphenation_inserts_a_discretionary() {
    // Four 30 point letters are 120 wide; the hyphen point after the second
    // letter lets the line end at 60 plus the 10 point hyphen.
    let table = aaaa();
    let mut lccode = [0u8; 256];
    lccode[usize::from(b'a')] = b'a';
    let h = hyphenator(&table, &lccode);
    let mut list = Vec::new();
    for i in 0..4 {
        if i > 0 {
            list.push(Node::disc(
                vec![Node::glyph(0, 45, Dimensions::new(10 * PT, 0, 0))],
                Vec::new(),
                Vec::new(),
            ));
        }
        list.push(Node::glyph(
            0,
            u32::from(b'a'),
            Dimensions::new(30 * PT, 0, 0),
        ));
    }
    let p = params(100);
    let lines = break_lines(&list, &p, Shape::default(), Some(&h));
    assert!(
        lines[0].hyphenated,
        "the first line ends at a discretionary"
    );
    match &lines[0].nodes[lines[0].nodes.len() - 2] {
        Node::Glyph(g) => assert_eq!(g.ch, u32::from(b'-')),
        other => panic!("expected the hyphen, got {other:?}"),
    }
}

#[test]
fn rule_failure_hyphenation_inserts_a_discretionary_1() {
    // Without a hyphen point the word cannot be broken.
    let table = Hyphenation::new();
    let mut lccode = [0u8; 256];
    lccode[usize::from(b'a')] = b'a';
    let h = hyphenator(&table, &lccode);
    let list = vec![
        Node::glyph(0, u32::from(b'a'), Dimensions::new(30 * PT, 0, 0)),
        Node::glyph(0, u32::from(b'a'), Dimensions::new(30 * PT, 0, 0)),
        Node::glyph(0, u32::from(b'a'), Dimensions::new(30 * PT, 0, 0)),
        Node::glyph(0, u32::from(b'a'), Dimensions::new(30 * PT, 0, 0)),
    ];
    let p = params(100);
    let lines = break_lines(&list, &p, Shape::default(), Some(&h));
    assert_eq!(lines.len(), 1);
    assert!(!lines[0].hyphenated);
    assert!(lines[0].overfull);
}

#[test]
fn the_last_line_keeps_its_fillskip_when_hyphenation_is_available() {
    // This paragraph fits \pretolerance, so the first pass breaks it without
    // looking at a discretionary.  The hyphenator still rewrites the list, and
    // the breaks found in the first pass must be read against the list they
    // numbered: otherwise the last line stops before its \parfillskip and is
    // set with finite glue instead of fil.
    let table = aaaa();
    let mut lccode = [0u8; 256];
    lccode[usize::from(b'a')] = b'a';
    let h = hyphenator(&table, &lccode);
    let mut list = Vec::new();
    for i in 0..3 {
        if i > 0 {
            list.push(glue(5, 100, 1));
        }
        for _ in 0..4 {
            list.push(Node::glyph(
                0,
                u32::from(b'a'),
                Dimensions::new(10 * PT, 0, 0),
            ));
        }
    }
    let p = params(100);
    let lines = break_lines(&list, &p, Shape::default(), Some(&h));
    let last = lines.last().expect("a line");
    assert!(
        last.nodes
            .iter()
            .any(|node| matches!(node, Node::Glue(g) if g.stretch_order == Order::Fil)),
        "the last line keeps its parfillskip: {:?}",
        last.nodes
    );
}

/// cmr10's metrics, for the tests that need a real ligature program.
struct Metrics(Tfm);

impl prelum_par::FontMetrics for Metrics {
    fn tfm(&self, _font: u16) -> Option<&Tfm> {
        Some(&self.0)
    }
}

fn cmr10() -> Option<Tfm> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../refs/engines/texlive-source/texk/dvipdfm-x/tests/cmr10.tfm");
    let bytes = std::fs::read(path).ok()?;
    Tfm::parse(&bytes).ok()
}

fn dims_of(tfm: &Tfm, ch: u8) -> Dimensions {
    let info = tfm.char_info(u16::from(ch)).expect("the character exists");
    Dimensions::new(info.width, info.height, info.depth)
}

// ----------------------------------------------------------------
// rule-success.AHyphenInsideALigatureResetsTheWord
// ----------------------------------------------------------------

#[test]
fn rule_success_a_hyphen_inside_a_ligature_resets_the_word() {
    let Some(tfm) = cmr10() else {
        return;
    };
    // "office": o, the ffi ligature, c, e, after a filler word and a space.
    let ffi = tfm.char_info(0x0E).expect("ffi");
    let metrics = Metrics(tfm);
    let list = vec![
        Node::glyph(1, u32::from(b'x'), Dimensions::new(200_000, 0, 0)),
        Node::glue(Glue::new(0, 300_000, 0)),
        Node::glyph(1, u32::from(b'o'), dims_of(&metrics.0, b'o')),
        Node::ligature(
            1,
            0x0E,
            Dimensions::new(ffi.width, ffi.height, ffi.depth),
            vec![b'f', b'f', b'i'],
            0,
        ),
        Node::glyph(1, u32::from(b'c'), dims_of(&metrics.0, b'c')),
        Node::glyph(1, u32::from(b'e'), dims_of(&metrics.0, b'e')),
    ];
    let mut table = Hyphenation::new();
    table.insert_exception(0, b"office", &[2]);
    let mut lccode = [0u8; 256];
    for c in b"office" {
        lccode[usize::from(*c)] = *c;
    }
    let hyphen = Node::glyph(1, u32::from(b'-'), dims_of(&metrics.0, b'-'));
    let h = Hyphenator {
        table: &table,
        lccode: &lccode,
        language: 0,
        left: 1,
        right: 1,
        hyphen,
        metrics: Some(&metrics),
    };
    // Wide enough for "fice" but not for "office": the only feasible break is
    // the one inside the ffi ligature, and the space before it supplies the
    // stretch the first line needs.
    let width = 1_000_000;
    let p = Params {
        width,
        ..params(100)
    };
    let lines = break_lines(&list, &p, Shape::default(), Some(&h));
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].hyphenated);

    // The first line is o f -, not o followed by the whole ligature.
    let first: Vec<u32> = lines[0]
        .nodes
        .iter()
        .filter_map(|n| match n {
            Node::Glyph(g) => Some(g.ch),
            Node::Ligature(l) => Some(l.ch),
            _ => None,
        })
        .collect();
    assert_eq!(
        first,
        vec![
            u32::from(b'x'),
            u32::from(b'o'),
            u32::from(b'f'),
            u32::from(b'-')
        ]
    );

    // The second line was set again: fice is fi-c-e, not f-f-i-c-e.
    let second: Vec<(u32, Vec<u8>)> = lines[1]
        .nodes
        .iter()
        .filter_map(|n| match n {
            Node::Glyph(g) => Some((g.ch, Vec::new())),
            Node::Ligature(l) => Some((l.ch, l.components.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        second,
        vec![
            (0x0C, vec![b'f', b'i']),
            (u32::from(b'c'), Vec::new()),
            (u32::from(b'e'), Vec::new()),
        ]
    );
}

// ----------------------------------------------------------------
// rule-failure.AHyphenInsideALigatureResetsTheWord.1
// ----------------------------------------------------------------

#[test]
fn rule_failure_a_hyphen_inside_a_ligature_resets_the_word_1() {
    let Some(tfm) = cmr10() else {
        return;
    };
    let ffi = tfm.char_info(0x0E).expect("ffi");
    let metrics = Metrics(tfm);
    // The word follows a glue, so the hyphenation pass does look at it.
    let list = vec![
        Node::glyph(1, u32::from(b'x'), Dimensions::new(200_000, 0, 0)),
        Node::glue(Glue::new(0, 300_000, 0)),
        Node::glyph(1, u32::from(b'o'), dims_of(&metrics.0, b'o')),
        Node::ligature(
            1,
            0x0E,
            Dimensions::new(ffi.width, ffi.height, ffi.depth),
            vec![b'f', b'f', b'i'],
            0,
        ),
        Node::glyph(1, u32::from(b'c'), dims_of(&metrics.0, b'c')),
        Node::glyph(1, u32::from(b'e'), dims_of(&metrics.0, b'e')),
    ];
    let mut table = Hyphenation::new();
    // A point between the f and the i stays inside the ligature too, but a
    // point after the whole word is not a break at all.
    table.insert_exception(0, b"office", &[6]);
    let mut lccode = [0u8; 256];
    for c in b"office" {
        lccode[usize::from(*c)] = *c;
    }
    let hyphen = Node::glyph(1, u32::from(b'-'), dims_of(&metrics.0, b'-'));
    let h = Hyphenator {
        table: &table,
        lccode: &lccode,
        language: 0,
        left: 1,
        right: 1,
        hyphen,
        metrics: Some(&metrics),
    };
    let p = Params {
        width: 1_000_000,
        ..params(100)
    };
    let lines = break_lines(&list, &p, Shape::default(), Some(&h));
    // With no point to break at the word is set as it was, ligature and all.
    assert_eq!(lines.len(), 1);
    assert!(matches!(lines[0].nodes[3], Node::Ligature(_)));
    assert!(!lines[0].hyphenated);
}

// ----------------------------------------------------------------
// HyphenationFollowsAGlue
// ----------------------------------------------------------------

/// Four 30 point `a`s: "aaaa", 120 wide, with a point after the second.
fn aaaa_letters() -> Vec<Node> {
    (0..4)
        .map(|_| {
            Node::glyph(
                0,
                u32::from(b'a'),
                Dimensions::new(30 * PT, 0, 0),
            )
        })
        .collect()
}

/// The width a line's nodes take.
fn width(nodes: &[Node]) -> Scaled {
    nodes.iter().map(|node| node.dims().width).sum()
}

#[test]
fn a_hyphenated_plan_maps_every_node_to_the_word_it_came_from() {
    // Two words; only the second is after a glue, so only its four letters
    // are hyphenated.  Every node the run produced -- characters and the
    // inserted discretionaries -- maps to the whole run's range.
    let table = aaaa();
    let mut lccode = [0u8; 256];
    lccode[usize::from(b'a')] = b'a';
    let h = hyphenator(&table, &lccode);
    let mut list = vec![word(20), glue(10, 0, 0)];
    list.extend(aaaa_letters());
    let plan = break_paragraph(&list, &params(100), Shape::default(), Some(&h));
    assert_eq!(plan.plain_ranges.len(), plan.nodes.len());
    let mut previous = 0;
    for &(start, end) in &plan.plain_ranges {
        assert!(start <= end, "a range is ordered");
        assert!(start >= previous, "ranges are monotonic");
        previous = start;
    }
    let mut discretionaries = 0;
    for (i, node) in plan.nodes.iter().enumerate() {
        if matches!(node, Node::Discretionary(_)) {
            discretionaries += 1;
            assert_eq!(
                plan.plain_ranges[i],
                (2, 6),
                "inserted at node {i} inside the second word"
            );
        }
    }
    assert!(discretionaries > 0, "the word has a hyphen point");
    assert!(
        plan.breaks
            .iter()
            .any(|b| b.hyphenated && matches!(plan.nodes.get(b.at), Some(Node::Discretionary(_)))),
        "the first line breaks at a discretionary"
    );
}

#[test]
fn rule_success_hyphenation_follows_a_glue() {
    // The 20 point word and the 10 point glue leave 70 points; "aa-" is 60
    // plus the 10 point hyphen, so the line is exactly 100 wide.
    let table = aaaa();
    let mut lccode = [0u8; 256];
    lccode[usize::from(b'a')] = b'a';
    let h = hyphenator(&table, &lccode);
    let mut list = vec![word(20), glue(10, 0, 0)];
    list.extend(aaaa_letters());
    let p = params(100);
    let lines = break_lines(&list, &p, Shape::default(), Some(&h));
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].hyphenated, "the word after the glue is broken");
    assert_eq!(width(&lines[0].nodes), 100 * PT);
}

#[test]
fn rule_failure_hyphenation_follows_a_glue_1() {
    // The same word with no glue before it: TeX's hyphenate runs at a glue
    // and reads the word after it (tex.web:17075), so the first word of a
    // paragraph is set whole, overfull here.
    let table = aaaa();
    let mut lccode = [0u8; 256];
    lccode[usize::from(b'a')] = b'a';
    let h = hyphenator(&table, &lccode);
    let p = params(100);
    let lines = break_lines(&aaaa_letters(), &p, Shape::default(), Some(&h));
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(!lines[0].hyphenated);
    assert!(lines[0].overfull, "120 points in a 100 point line");
}
