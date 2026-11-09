//! The line breaker: legal breaks, demerits, hyphenation, the last line.
//!
//! Test names follow the obligations in spec/par.allium.  Every width is in
//! scaled points; one "point" here is a round number of them, so the badness
//! arithmetic is easy to follow.

use prelum_box::{Dimensions, Glue, MathNode, Node, Order, Scaled};
use prelum_font_tfm::Tfm;
use prelum_hyphen::Hyphenation;
use prelum_par::{break_lines, Hyphenator, Line, Params, Shape};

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

/// The words, separated by the same glue.
fn words(widths: &[i64], between: Node) -> Vec<Node> {
    let mut list = Vec::new();
    for (i, w) in widths.iter().enumerate() {
        if i > 0 {
            list.push(between.clone());
        }
        list.push(word(*w));
    }
    list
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

fn break_with(list: &[Node], params: &Params) -> Vec<Line> {
    break_lines(list, params, Shape::default(), None)
}

fn line_count(list: &[Node], params: &Params) -> usize {
    break_with(list, params).len()
}

/// The words of a line, counted as its glyphs.
fn glyphs(line: &Line) -> usize {
    line.nodes
        .iter()
        .filter(|n| matches!(n, Node::Glyph(_)))
        .count()
}

// ----------------------------------------------------------------
// Legal breaks
// ----------------------------------------------------------------

#[test]
fn rule_success_a_break_is_legal_at_glue_penalty_or_kern() {
    // Three 40 point words do not fit in a 100 point line, so the break
    // after the second word is the only way to two lines.
    let p = params(100);
    let g = || glue(0, 100, 0);
    // A glue between two words.
    let list = vec![word(40), g(), word(40), g(), word(40)];
    assert_eq!(line_count(&list, &p), 2);
    // A penalty below infinity.
    let list = vec![word(40), g(), word(40), Node::penalty(0), word(40)];
    assert_eq!(line_count(&list, &p), 2);
    // A kern that is followed by glue.
    let list = vec![word(40), g(), word(40), Node::kern(0), g(), word(40)];
    assert_eq!(line_count(&list, &p), 2);
}

#[test]
fn rule_failure_a_break_is_legal_at_glue_penalty_or_kern_1() {
    let p = params(100);
    // A kern with no glue after it is not a breakpoint, so the 120 points of
    // word stay on one overfull line.
    let list = vec![word(40), glue(0, 100, 0), word(40), Node::kern(0), word(40)];
    assert_eq!(line_count(&list, &p), 1);
    // An infinite penalty forbids the break (tex.web:16406).
    let list = vec![
        word(40),
        glue(0, 100, 0),
        word(40),
        Node::penalty(10_000),
        word(40),
    ];
    assert_eq!(line_count(&list, &p), 1);
}

#[test]
fn rule_success_a_break_node_stays_in_the_line() {
    let p = params(100);
    // A break taken at a penalty keeps the penalty node, right before the
    // \rightskip glue that takes the place of the glue the break removed.
    let list = vec![
        word(40),
        glue(0, 100, 0),
        word(40),
        Node::penalty(0),
        word(40),
    ];
    let lines = break_with(&list, &p);
    assert_eq!(lines.len(), 2);
    let tail: Vec<&Node> = lines[0].nodes.iter().rev().take(2).collect();
    assert!(matches!(tail[0], Node::Glue(_)), "{:?}", lines[0].nodes);
    assert!(matches!(tail[1], Node::Penalty(0)), "{:?}", lines[0].nodes);
}

#[test]
fn rule_failure_a_break_node_stays_in_the_line_1() {
    let p = params(100);
    // A break taken at a glue drops the glue: only the rightskip is left.
    let list = vec![
        word(40),
        glue(0, 100, 0),
        word(40),
        glue(0, 100, 0),
        word(40),
    ];
    let lines = break_with(&list, &p);
    assert_eq!(lines.len(), 2);
    assert!(
        !lines[0].nodes.iter().any(|n| matches!(n, Node::Penalty(_))),
        "{:?}",
        lines[0].nodes
    );
    assert!(matches!(lines[0].nodes.last(), Some(Node::Glue(_))));
}

#[test]
fn rule_success_a_line_carries_leftskip_and_rightskip() {
    // Both skips are background glue (tex.web:16310): the first line carries
    // them like any other, on top of whatever indent the caller put in.
    let mut p = params(100);
    p.left_skip = Glue::new(7 * PT, 0, 0);
    p.right_skip = Glue::new(3 * PT, 0, 0);
    let list = words(&[40, 40], glue(2, 0, 0));
    let lines = break_with(&list, &p);
    let line = &lines[0];
    assert!(
        matches!(line.nodes.first(), Some(Node::Glue(g)) if g.width == 7 * PT),
        "{:?}",
        line.nodes
    );
    assert!(
        line.nodes
            .iter()
            .any(|n| matches!(n, Node::Glue(g) if g.width == 3 * PT)),
        "{:?}",
        line.nodes
    );
}

#[test]
fn rule_success_only_a_line_after_a_break_is_pruned() {
    // A paragraph whose first node is glue keeps it: the pruning applies to
    // the beginning of the *next* line only (tex.web:17296).
    let mut list = vec![glue(-8, 0, 0)];
    list.extend(words(&[10], glue(1, 0, 0)));
    let lines = break_with(&list, &params(100));
    assert!(
        matches!(lines[0].nodes.first(), Some(Node::Glue(g)) if g.width == -8 * PT),
        "{:?}",
        lines[0].nodes
    );
}

#[test]
fn rule_failure_only_a_line_after_a_break_is_pruned_1() {
    // After a forced break, the glue at the start of the next line is gone.
    let mut list = words(&[10], glue(1, 0, 0));
    list.push(Node::penalty(-10_000));
    list.push(glue(8, 0, 0));
    list.push(word(10));
    let lines = break_with(&list, &params(100));
    assert_eq!(lines.len(), 2);
    assert!(
        matches!(lines[1].nodes.first(), Some(Node::Glyph(_))),
        "{:?}",
        lines[1].nodes
    );
}

// ----------------------------------------------------------------
// A break at a discretionary carries its penalty
// ----------------------------------------------------------------

/// A paragraph whose only breaks are two discretionaries: the first has no
/// pre-break text, the second carries a hyphen.  Every line is infinitely
/// stretchable, so both breaks cost no badness and the demerits decide.
fn two_discretionaries(parameters: &Params) -> Vec<Line> {
    let list = vec![
        word(49),
        Node::disc(Vec::new(), Vec::new(), Vec::new()),
        word(49),
        Node::disc(vec![word(1)], Vec::new(), Vec::new()),
        word(49),
    ];
    break_with(&list, parameters)
}

fn stretchable(points: i64) -> Params {
    let mut p = params(points);
    // The first pass does not hyphenate, so the discretionaries are not
    // breaks there.
    p.pretolerance = -1;
    p.tolerance = 10_000;
    p.line_penalty = 0;
    p.adj_demerits = 0;
    p.double_hyphen_demerits = 0;
    p.final_hyphen_demerits = 0;
    p.right_skip = Glue::new(0, PT, 0).with_stretch_order(Order::Fil);
    p
}

#[test]
fn rule_success_a_break_at_a_discretionary_carries_its_penalty() {
    // `try_break(ex_hyphen_penalty,hyphenated)` when the pre-break text is
    // empty, `try_break(hyphen_penalty,hyphenated)` otherwise
    // (tex.web:17130).  Making the first expensive must move the break to
    // the second, and the other way round.
    let mut p = stretchable(100);
    p.ex_hyphen_penalty = 0;
    p.hyphen_penalty = 10_000;
    assert_eq!(glyphs(&two_discretionaries(&p)[0]), 1);

    let mut p = stretchable(100);
    p.ex_hyphen_penalty = 10_000;
    p.hyphen_penalty = 0;
    assert_eq!(glyphs(&two_discretionaries(&p)[0]), 3);
}

// ----------------------------------------------------------------
// Demerits
// ----------------------------------------------------------------

#[test]
fn rule_success_the_lines_have_the_fewest_demerits() {
    // 60 + 30 on the first line is 90, which costs 3 in badness; 60 alone
    // costs 236.  The cheaper sequence is the one chosen.
    let p = params(100);
    let list = words(&[60, 30, 60], glue(0, 30, 0));
    let lines = break_with(&list, &p);
    assert_eq!(lines.len(), 2);
    assert_eq!(glyphs(&lines[0]), 2);
    assert_eq!(glyphs(&lines[1]), 1);
}

#[test]
fn rule_failure_the_lines_have_the_fewest_demerits_1() {
    // 90 points of word in a 100 point line: the only sequence is one line.
    let p = params(100);
    let list = words(&[90, 10], glue(0, 10, 0));
    let lines = break_with(&list, &p);
    assert_eq!(lines.len(), 1);
    assert_eq!(glyphs(&lines[0]), 2);
}

#[test]
fn rule_success_a_fitness_class_change_costs_demerits() {
    // Two lines of 60 and 90 leave a very loose line next to a decent one.
    // That jump is free at \adjdemerits=0 and costs 10000 when it is not,
    // which is enough to make three lines the better bargain.
    let list = words(&[20, 40, 50, 20, 20], glue(0, 40, 0));
    let mut p = params(100);
    p.adj_demerits = 0;
    assert_eq!(line_count(&list, &p), 2);
    p.adj_demerits = 10_000;
    assert_eq!(line_count(&list, &p), 3);
}

#[test]
fn rule_failure_a_fitness_class_change_costs_demerits_1() {
    // Two decent lines are one class apart at most, so \adjdemerits changes
    // nothing.
    let list = words(&[50, 50, 50, 50], glue(0, 100, 0));
    let mut p = params(100);
    p.adj_demerits = 0;
    let without = break_with(&list, &p);
    p.adj_demerits = 10_000;
    let with = break_with(&list, &p);
    assert_eq!(without.len(), 2);
    assert_eq!(with.len(), 2);
    assert_eq!(glyphs(&without[0]), glyphs(&with[0]));
}

// ----------------------------------------------------------------
// Overfull lines
// ----------------------------------------------------------------

#[test]
fn rule_success_an_overfull_line_is_reported() {
    // 120 points of word in a 100 point line cannot shrink at all.
    let p = params(100);
    let lines = break_with(&[word(120)], &p);
    assert_eq!(lines.len(), 1);
    assert!(lines[0].overfull);
    assert_eq!(lines[0].badness, 10_001);
}

#[test]
fn rule_failure_an_overfull_line_is_reported_1() {
    // A line that fits is not overfull, and its badness says how loose it is.
    let p = params(100);
    let lines = break_with(&[word(90)], &p);
    assert_eq!(lines.len(), 1);
    assert!(!lines[0].overfull);
    assert!(lines[0].badness < 10_000);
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

// ----------------------------------------------------------------
// The last line
// ----------------------------------------------------------------

#[test]
fn rule_success_the_last_line_takes_the_parfillskip() {
    let p = params(100);
    let list = words(&[30, 30, 30], glue(0, 100, 0));
    let lines = break_with(&list, &p);
    let last = lines.last().expect("a line");
    // \rightskip is appended after \parfillskip (tex.web:17400).
    let fillskip = &last.nodes[last.nodes.len() - 2];
    match fillskip {
        Node::Glue(g) => {
            assert_eq!(g.stretch_order, Order::Fil);
            assert_eq!(g.stretch, PT);
        }
        other => panic!("expected the parfillskip, got {other:?}"),
    }
}

#[test]
fn rule_failure_the_last_line_takes_the_parfillskip_1() {
    // Only the last line is closed by \parfillskip.
    let p = params(100);
    let list = words(&[40, 40, 40], glue(0, 100, 0));
    let lines = break_with(&list, &p);
    assert_eq!(lines.len(), 2);
    for node in &lines[0].nodes {
        if let Node::Glue(g) = node {
            assert_ne!(
                g.stretch_order,
                Order::Fil,
                "the first line has no fillskip"
            );
        }
    }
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
// AFormulaIsNotBrokenOrHyphenated
// ----------------------------------------------------------------

fn mathon() -> Node {
    Node::Math(MathNode {
        before: true,
        width: 0,
    })
}

fn mathoff() -> Node {
    Node::Math(MathNode {
        before: false,
        width: 0,
    })
}

#[test]
fn rule_success_a_formula_is_not_broken_or_hyphenated() {
    // Three 25 point words with 10 point glue: 95 wide, and each glue can
    // take 10 more, so the line settles at badness 1.  The middle glue is
    // inside the formula; were it a breakpoint the line would be 60 wide and
    // 6400 bad.
    let list = vec![
        word(25),
        glue(10, 10, 0),
        mathon(),
        word(25),
        glue(10, 10, 0),
        word(25),
        mathoff(),
        glue(10, 10, 0),
        word(25),
    ];
    let p = params(100);
    let lines = break_lines(&list, &p, Shape::default(), None);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(width(&lines[0].nodes), 95 * PT);
    assert!(!lines[0].hyphenated);
}
