//! Hyphenation: pattern tables, the discretionary it inserts, TFM re-setting
//! of a ligature and XeTeX reshaping.
//!
//! This file is the `hyphen` feature's contract; `par.rs` is the breaker
//! itself and runs in both builds.

#![cfg(feature = "hyphen")]

use prelum_box::{
    Dimensions, Glue, LeaderKind, Leaders, Node, Order, Scaled, KERN_TAG_ACCENT,
    KERN_TAG_EXPLICIT,
};
use prelum_font_tfm::{set_word, Piece, Tfm};
use prelum_hyphen::Hyphenation;
use prelum_par::{
    break_lines, break_lines_with_looseness, break_paragraph, break_paragraph_owned, Hyphenator,
    Line, Params, Shape,
};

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
        last_line_fit: 0,
        text_direction: false,
    }
}


/// Break with no hyphenator, the way the narrow-measure checks do.
fn break_with(list: &[Node], params: &Params) -> Vec<Line> {
    break_lines(list, params, Shape::default(), None)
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
        use_lua_hyphen_data: false,
        metrics: None,
        reshape: None,
    }
}

#[test]
fn a_first_pass_break_at_an_explicit_hyphen_does_not_hyphenate() {
    // An explicit hyphen's empty discretionary is a break in every pass
    // (tex.web:17086).  The first pass can therefore break here without
    // running automatic hyphenation, which is confined to the second pass
    // (tex.web:17079); a run that ignored it there would hyphenate the
    // hyphenatable words and leave discretionaries in the paragraph.
    let table = aaaa();
    let mut lccode = [0u8; 256];
    lccode[usize::from(b'a')] = b'a';
    let h = hyphenator(&table, &lccode);
    let mut list = Vec::new();
    for _ in 0..4 {
        list.push(Node::glyph(
            0,
            u32::from(b'a'),
            Dimensions::new(10 * PT, 0, 0),
        ));
    }
    let explicit = list.len();
    list.push(Node::disc(Vec::new(), Vec::new(), Vec::new()));
    for _ in 0..4 {
        list.push(Node::glyph(
            0,
            u32::from(b'a'),
            Dimensions::new(10 * PT, 0, 0),
        ));
    }
    let p = params(40);
    let plan = break_paragraph(&list, &p, Shape::default(), Some(&h));
    assert_eq!(
        plan.breaks[0].at, explicit,
        "the first pass breaks at the explicit hyphen: {:?}",
        plan.breaks
    );
}

#[test]
fn a_discretionary_after_the_word_aborts_hyphenation() {
    // TeX's post-word check accepts glue and penalties but a discretionary
    // (the empty one after an explicit hyphen) aborts (tex.web:17645), so
    // `multiple-line` has no point inside `multiple`.
    let table = aaaa();
    let mut lccode = [0u8; 256];
    lccode[usize::from(b'a')] = b'a';
    let h = hyphenator(&table, &lccode);
    let mut list = Vec::new();
    for _ in 0..4 {
        list.push(Node::glyph(
            0,
            u32::from(b'a'),
            Dimensions::new(10 * PT, 0, 0),
        ));
    }
    list.push(Node::disc(Vec::new(), Vec::new(), Vec::new()));
    for _ in 0..4 {
        list.push(Node::glyph(
            0,
            u32::from(b'a'),
            Dimensions::new(10 * PT, 0, 0),
        ));
    }
    let p = params(30);
    let plan = break_paragraph(&list, &p, Shape::default(), Some(&h));
    assert!(
        !plan
            .nodes
            .iter()
            .any(|node| matches!(node, Node::Discretionary(d) if !d.pre.is_empty())),
        "no hyphen points before the explicit hyphen: {:?}",
        plan.nodes
    );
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

    fn hyphen_char(&self, _font: u16) -> Option<u32> {
        Some(u32::from(b'-'))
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
        use_lua_hyphen_data: false,
        metrics: Some(&metrics),
        reshape: None,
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
        use_lua_hyphen_data: false,
        metrics: Some(&metrics),
        reshape: None,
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
fn a_leaders_fill_makes_the_first_pass_feasible_without_hyphenation() {
    // Leaders are a glue node to the line breaker: their fill stretch is
    // infinite, so the first pass succeeds and no discretionary is inserted.
    let table = aaaa();
    let mut lccode = [0u8; 256];
    lccode[usize::from(b'a')] = b'a';
    let h = hyphenator(&table, &lccode);
    let mut p = params(200);
    p.par_fillskip = Glue::default();
    p.tolerance = 10_000;
    let mut list = aaaa_letters();
    list.push(Node::Leaders(Box::new(Leaders {
        kind: LeaderKind::Normal,
        glue: Glue::new(0, PT, 0).with_stretch_order(Order::Fill),
        leader: Box::new(Node::glyph(
            0,
            u32::from(b'x'),
            Dimensions::new(PT, 0, 0),
        )),
    })));
    let lines = break_lines(&list, &p, Shape::default(), Some(&h));
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].badness, 0);
    assert!(!lines[0]
        .nodes
        .iter()
        .any(|n| matches!(n, Node::Discretionary(_))));
}

#[test]
fn a_hyphenated_plan_with_no_points_keeps_the_word_range_mapping() {
    // The first pass fails, so hyphenation runs; this table has no points at
    // all.  The nodes stay as they were, but the word's nodes still map to
    // the whole word range, as the hyphenation pass maps them.
    let table = Hyphenation::new();
    let mut lccode = [0u8; 256];
    lccode[usize::from(b'a')] = b'a';
    let h = hyphenator(&table, &lccode);
    let mut list = vec![word(20), glue(10, 0, 0)];
    list.extend(aaaa_letters());
    let plan = break_paragraph(&list, &params(100), Shape::default(), Some(&h));
    let plain = break_paragraph(&list, &params(100), Shape::default(), None);
    assert_eq!(plan.nodes, plain.nodes);
    assert!(!plan
        .nodes
        .iter()
        .any(|node| matches!(node, Node::Discretionary(_))));
    assert_eq!(plan.plain_ranges[2..6], vec![(2, 6); 4]);
}

#[test]
fn an_owned_plan_matches_the_borrowed_one_with_hyphenation() {
    let table = aaaa();
    let mut lccode = [0u8; 256];
    lccode[usize::from(b'a')] = b'a';
    let h = hyphenator(&table, &lccode);
    let mut list = vec![word(20), glue(10, 0, 0)];
    list.extend(aaaa_letters());
    let borrowed = break_paragraph(&list, &params(100), Shape::default(), Some(&h));
    let owned = break_paragraph_owned(list, &params(100), Shape::default(), Some(&h));
    assert_eq!(owned.nodes, borrowed.nodes);
    assert_eq!(owned.breaks, borrowed.breaks);
    assert_eq!(owned.plain_ranges, borrowed.plain_ranges);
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

// ----------------------------------------------------------------
// The narrow measure: cmr10 and plain's paragraph parameters
// ----------------------------------------------------------------

/// The nodes `set_word` makes of one word: glyphs, ligatures and kerns
/// (tex.web:20230).  Three glyph nodes are not the word TeX sets: "fff" is
/// the ff ligature plus an f and measures 8.88893pt, not 15pt, and "ggg" is
/// 15.00005pt, not 16.66672pt.
fn set(tfm: &Tfm, text: &str) -> Vec<Node> {
    let chars: Vec<u32> = text.bytes().map(u32::from).collect();
    set_word(tfm, &chars, true)
        .into_iter()
        .filter_map(|piece| match piece {
            Piece::Glyph { ch, info } => Some(Node::glyph(
                0,
                ch,
                Dimensions::new(info.width, info.height, info.depth),
            )),
            Piece::Ligature {
                ch,
                info,
                components,
                boundaries,
            } => Some(Node::ligature(
                0,
                ch,
                Dimensions::new(info.width, info.height, info.depth),
                components,
                boundaries,
            )),
            Piece::Kern(width) => Some(Node::kern(width)),
            Piece::Missing(_) => None,
        })
        .collect()
}

/// A paragraph of `words` separated by cmr10's interword glue: fontdimen 2,
/// 3 and 4, which are `\spaceskip`'s stand-ins (tex.web:20330).
fn paragraph(tfm: &Tfm, words: &[&str]) -> Vec<Node> {
    let gap = Node::glue(Glue::new(
        tfm.param(1).expect("a space"),
        tfm.param(2).expect("stretch"),
        tfm.param(3).expect("shrink"),
    ));
    let mut list = Vec::new();
    for (i, word) in words.iter().enumerate() {
        if i > 0 {
            list.push(gap.clone());
        }
        list.extend(set(tfm, word));
    }
    list
}

/// "aaa" through "nnn": the battery's words.
const WORDS: [&str; 14] = [
    "aaa", "bbb", "ccc", "ddd", "eee", "fff", "ggg", "hhh", "iii", "jjj", "kkk", "lll", "mmm",
    "nnn",
];

#[test]
fn the_narrow_measure_breaks_into_three_lines_like_tex() {
    let Some(tfm) = cmr10() else { return };
    // Real TeX: `\hsize=40pt`, "aaa bbb ccc ddd eee fff ggg", `\par`, then
    // `\showthe\prevgraf` prints `> 3.` and the vbox is 30.94pt high.  Each
    // of the first two lines is overfull: plain's tolerance rejects every
    // feasible way to fit three words, so the last pass overfills them.
    let list = paragraph(&tfm, &WORDS[..7]);
    let lines = break_with(&list, &params(40));
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(lines[0].overfull, "{lines:?}");
}

#[test]
fn the_extra_line_is_initex_tolerance_not_a_breaker_rule() {
    let Some(tfm) = cmr10() else { return };
    let list = paragraph(&tfm, &WORDS[..7]);
    // iniTeX leaves `\pretolerance` at zero and `\tolerance` at 10000
    // (tex.web:5235); plain.tex is what lowers them to 100 and 200, and
    // Interpreter::plain is what has to install those values.  Given the
    // iniTeX set the same paragraph is four lines in real TeX too: the
    // second pass accepts four loose lines and the last pass never runs.
    let mut initex = params(40);
    initex.pretolerance = 0;
    initex.tolerance = 10_000;
    initex.line_penalty = 0;
    initex.hyphen_penalty = 0;
    initex.ex_hyphen_penalty = 0;
    initex.adj_demerits = 0;
    initex.double_hyphen_demerits = 0;
    initex.final_hyphen_demerits = 0;
    assert_eq!(break_with(&list, &initex).len(), 4);
    // plain.tex's values (what `params` carries) reject the four-line
    // solution in the second pass, so the last pass may overfill a line.
    assert_eq!(break_with(&list, &params(40)).len(), 3);
}

#[test]
fn the_battery_agrees_with_tex() {
    let Some(tfm) = cmr10() else { return };
    // `\showthe\prevgraf` from real tex at plain's parameters, for the
    // widths where the last pass decides: a three-word line at 40 or 50
    // points cannot stretch, only shrink, and its badness sits on either
    // side of plain's tolerance.
    for (hsize, n, expected) in [
        (40_i64, 4_usize, 2_usize),
        (40, 6, 2),
        (40, 7, 3),
        (40, 9, 3),
        (40, 10, 4),
        (50, 7, 2),
        (50, 10, 3),
        (60, 9, 3),
        (80, 7, 2),
        (80, 11, 2),
        (120, 7, 1),
        (120, 8, 2),
    ] {
        let list = paragraph(&tfm, &WORDS[..n]);
        assert_eq!(
            break_with(&list, &params(hsize)).len(),
            expected,
            "\\hsize={hsize}pt, {n} words"
        );
    }
}

#[test]
fn rule_success_parshape_line_classes_pick_the_office_hyphen() {
    let Some(tfm) = cmr10() else { return };
    // `\hsize=90pt \parindent=-1em \leftskip=0pt plus 1em
    //  \parshape=2 1em 40pt 10pt 80pt`: the first line is 40pt wide and
    // every later line 80pt, so the second line uses a different width and
    // the first line must hyphenate "office" after "of" (the reference
    // pdftex sets `aaabbbof-` on the first line, then the rest of office).
    let metrics = Metrics(tfm);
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
        use_lua_hyphen_data: false,
        metrics: Some(&metrics),
        reshape: None,
    };
    let words = [
        "aaa", "bbb", "office", "ccc", "ddd", "eee", "fff", "ggg", "hhh",
    ];
    // The negative \parindent is the empty box `new_graf` puts at the head
    // of the paragraph (tex.web:21125).
    let mut list = vec![Node::kern(-10 * PT)];
    list.extend(paragraph(&metrics.0, &words));
    let shape_lines = [(10 * PT, 40 * PT), (10 * PT, 80 * PT)];
    let shape = Shape {
        lines: &shape_lines,
        hang_after: 0,
        hang_indent: 0,
    };
    let mut p = params(90);
    p.left_skip = Glue::new(0, 10 * PT, 0);
    let lines = break_lines(&list, &p, shape, Some(&h));
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(lines[0].hyphenated, "the first line ends at the office hyphen");
    let first: String = lines[0]
        .nodes
        .iter()
        .filter_map(|n| match n {
            Node::Glyph(g) => char::from_u32(g.ch),
            _ => None,
        })
        .collect();
    assert_eq!(first, "aaabbbof-", "{:?}", lines[0].nodes);
}

#[test]
fn looseness_matches_tex_on_a_twenty_line_paragraph() {
    let Some(tfm) = cmr10() else { return };
    // \hsize=120pt \pretolerance=100 \tolerance=10000 with 140 words of
    // `aaa bbb ... nnn` setting 20 lines in pdftex (hyphenchar -1, so the
    // initex/plain hyphenator adds nothing).  The reference line counts for
    // \looseness -1, 0, 1, 2, 3 are 20, 20, 21, 22, 23.
    let words: Vec<String> = (0..140)
        .map(|i| WORDS[i % WORDS.len()].to_string())
        .collect();
    let refs: Vec<&str> = words.iter().map(String::as_str).collect();
    let list = paragraph(&tfm, &refs);
    let mut p = params(120);
    p.tolerance = 10_000;
    for (looseness, expected) in [(-1, 20), (0, 20), (1, 21), (2, 22), (3, 23)] {
        let lines = break_lines_with_looseness(&list, &p, Shape::default(), None, looseness);
        assert_eq!(
            lines.len(),
            expected,
            "\\looseness={looseness} on a twenty-line paragraph"
        );
    }
}

#[test]
fn a_non_normal_kern_before_a_word_suppresses_its_hyphenation() {
    let table = aaaa();
    let mut lccode = [0u8; 256];
    lccode[usize::from(b'a')] = b'a';
    let h = hyphenator(&table, &lccode);
    let mut p = params(100);
    p.pretolerance = -1;

    let split = |kern: Vec<Node>| {
        let mut list = vec![word(20), glue(0, 100, 0)];
        list.extend(kern);
        list.extend(aaaa_letters());
        let plan = break_paragraph(&list, &p, Shape::default(), Some(&h));
        plan.nodes
            .iter()
            .any(|node| matches!(node, Node::Discretionary(_)))
    };

    // A normal kern between the glue and the word is skipped by the
    // pre-hyphenation lookahead, so the word is hyphenated.
    assert!(split(vec![Node::kern(5 * PT)]));
    // Explicit and accent kerns are not normal, so the following word is not
    // hyphenated at all.
    assert!(!split(vec![
        Node::Tag(KERN_TAG_EXPLICIT),
        Node::kern(5 * PT)
    ]));
    assert!(!split(vec![
        Node::Tag(KERN_TAG_ACCENT),
        Node::kern(5 * PT)
    ]));
}

#[test]
fn lua_hyphen_language_data_controls_breaks_and_glyphs() {
    let Some(tfm) = cmr10() else {
        return;
    };
    let metrics = Metrics(tfm);
    let mut table = Hyphenation::new();
    // The pattern matches "bb" but not "aa": only the \hjcode mapping can
    // turn the four a's into hyphenatable letters.
    table.insert_pattern(0, b"bb", &[0, 1, 0]).expect("a pattern");
    table.set_hj_code(0, u32::from(b'a'), i32::from(b'b'));
    table.set_pre_hyphen_char(0, i32::from(b'A'));
    table.set_post_hyphen_char(0, i32::from(b'B'));
    let mut lccode = [0u8; 256];
    lccode[usize::from(b'a')] = b'a';
    let a_dims = dims_of(&metrics.0, b'a');
    let mut list = vec![Node::glue(Glue::new(0, 0, 0))];
    list.extend((0..4).map(|_| Node::glyph(1, u32::from(b'a'), a_dims)));
    let mut p = params(100);
    p.pretolerance = -1;
    p.tolerance = 10_000;

    macro_rules! make_h {
        ($table:expr) => {
            Hyphenator {
                table: $table,
                lccode: &lccode,
                language: 0,
                left: 1,
                right: 1,
                hyphen: Node::glyph(1, u32::from(b'-'), dims_of(&metrics.0, b'-')),
                use_lua_hyphen_data: true,
                metrics: Some(&metrics),
                reshape: None,
            }
        };
    }
    let h = make_h!(&table);
    let plan = break_paragraph(&list, &p, Shape::default(), Some(&h));
    let disc = plan
        .nodes
        .iter()
        .find_map(|node| match node {
            Node::Discretionary(d) if !d.pre.is_empty() => Some(d),
            _ => None,
        })
        .expect("the hjcode mapping makes the word hyphenatable");
    let pre_ch = disc.pre.iter().find_map(|node| match node {
        Node::Glyph(g) => Some(g.ch),
        _ => None,
    });
    let post_ch = disc.post.iter().find_map(|node| match node {
        Node::Glyph(g) => Some(g.ch),
        _ => None,
    });
    assert_eq!(pre_ch, Some(u32::from(b'A')));
    assert_eq!(post_ch, Some(u32::from(b'B')));

    table.set_hyphenation_min(0, 5);
    let h = make_h!(&table);
    let plan = break_paragraph(&list, &p, Shape::default(), Some(&h));
    assert!(
        !plan
            .nodes
            .iter()
            .any(|node| matches!(node, Node::Discretionary(d) if !d.pre.is_empty())),
        "hyphenationmin suppresses the short word: {:?}",
        plan.nodes
    );
}
