//! The line breaker: legal breaks, demerits, hyphenation, the last line.
//!
//! Test names follow the obligations in spec/par.allium.  Every width is in
//! scaled points; one "point" here is a round number of them, so the badness
//! arithmetic is easy to follow.

use prelum_box::{
    Dimensions, DirKind, Glue, MathNode, Node, Order, Scaled, KERN_TAG_ACCENT, KERN_TAG_EXPLICIT,
};
use prelum_par::{
    break_lines, break_lines_owned, break_lines_with_looseness,
    break_lines_with_lr_looseness_from, break_paragraph, break_paragraph_looseness,
    break_paragraph_owned, BrokenParagraph, Line, Params, Shape,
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
        last_line_fit: 0,
        text_direction: false,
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
fn an_infinite_discretionary_penalty_inhibits_the_break() {
    // `\hyphenpenalty=10000` (or `\exhyphenpenalty`) is `\inf_penalty`, not
    // merely a large cost: `try_break` returns before considering the break
    // (tex.web:16406).  Both kinds of discretionary must be ignored, leaving
    // the 98/99-point line overfull in the 60-point measure.
    for pre in [Vec::new(), vec![word(1)]] {
        let mut p = stretchable(60);
        p.ex_hyphen_penalty = 10_000;
        p.hyphen_penalty = 10_000;
        let list = vec![
            word(49),
            Node::disc(pre, Vec::new(), Vec::new()),
            word(49),
        ];
        let lines = break_with(&list, &p);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].overfull, "{lines:?}");
    }
}

#[test]
fn a_discretionary_penalty_at_eject_penalty_is_forced() {
    // A penalty at or below `\eject_penalty` is clamped to a forced break
    // (tex.web:16406), so the rest of the paragraph cannot stay on one line
    // even though it would fit and cost fewer demerits.
    let mut p = stretchable(100);
    p.line_penalty = 10;
    p.hyphen_penalty = -10_000;
    let list = vec![
        word(49),
        Node::disc(vec![word(1)], Vec::new(), Vec::new()),
        word(49),
    ];
    let plan = break_paragraph(&list, &p, Shape::default(), None);
    assert_eq!(plan.breaks.len(), 2, "{:?}", plan.breaks);
    assert!(plan.breaks[0].hyphenated);
    assert!(plan.breaks[0].forced);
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
fn rule_success_artificial_demerits_let_the_final_pass_continue() {
    // The 120 point word cannot shrink into a 100 point line, so every active
    // node would deactivate.  On the final pass TeX keeps one break with
    // artificial demerits (zero, not the overfull line's huge demerits) so the
    // paragraph still finishes as two lines instead of one fallback line
    // (tex.web:16682).
    let p = params(100);
    let list = vec![word(120), glue(0, 100, 0), word(40)];
    let lines = break_with(&list, &p);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].overfull);
    assert_eq!(lines[0].badness, 10_001);
    assert_eq!(glyphs(&lines[0]), 1);
    assert_eq!(glyphs(&lines[1]), 1);
    assert!(!lines[1].overfull);
}

#[test]
fn rule_success_looseness_still_selects_a_line_after_an_artificial_break() {
    // The first line is forced overfull on the final pass by artificial
    // demerits; the remaining words still have a one-line-longer feasible
    // solution, which \looseness=1 chooses when tolerance allows the looser
    // one-word lines.
    let mut p = params(100);
    p.pretolerance = -1;
    p.tolerance = 10_000;
    let list = vec![
        word(120),
        glue(0, 100, 0),
        word(40),
        glue(0, 100, 0),
        word(40),
        glue(0, 100, 0),
        word(40),
    ];
    let plain = break_lines_with_looseness(&list, &p, Shape::default(), None, 0);
    let loose = break_lines_with_looseness(&list, &p, Shape::default(), None, 1);
    assert!(plain[0].overfull, "{plain:?}");
    assert_eq!(
        loose.len(),
        plain.len() + 1,
        "plain={plain:?} loose={loose:?}"
    );
}

#[test]
fn rule_success_a_continued_paragraph_uses_its_global_line_number() {
    // TeX sets cur_line := prev_graf+1 in line_break, so a paragraph
    // resumed after a display indexes \parshape with its continued line
    // number (tex.web:17272).
    let mut p = params(100);
    p.right_skip = Glue::new(0, 100 * PT, 0);
    let list = words(&[30, 30, 30], glue(10, 100, 0));
    let shape_lines = [(0, 40 * PT), (0, 150 * PT), (0, 150 * PT)];
    let shape = Shape {
        lines: &shape_lines,
        ..Shape::default()
    };
    let (first, _) =
        break_lines_with_lr_looseness_from(&list, &p, shape, None, &[], 0, 1);
    let (continued, _) =
        break_lines_with_lr_looseness_from(&list, &p, shape, None, &[], 0, 2);
    assert_eq!(first.len(), 2, "line 1 is narrow: {first:?}");
    assert_eq!(continued.len(), 1, "line 2 is wide: {continued:?}");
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



// ----------------------------------------------------------------
// AFormulaIsNotBrokenOrHyphenated
// ----------------------------------------------------------------

#[test]
fn a_plan_names_the_forced_end_of_the_paragraph() {
    let list = words(&[30, 30], glue(0, 100, 0));
    let plan = break_paragraph(&list, &params(100), Shape::default(), None);
    let last = plan.breaks.last().expect("a break");
    assert_eq!(last.at, plan.nodes.len());
    assert!(last.forced);
    assert!(!last.hyphenated);
    assert_eq!(plan.plain_ranges.len(), plan.nodes.len());
}

#[test]
fn the_plan_maps_the_parfillskip_sentinel_and_a_replaced_tail() {
    // The input ends with glue: with_parfillskip turns that node into the
    // INF penalty and appends only the fillskip.
    let list = vec![word(30), glue(0, 100, 0)];
    let input_len = list.len();
    let plan = break_paragraph(&list, &params(100), Shape::default(), None);
    assert_eq!(plan.nodes.len(), input_len + 1);
    assert_eq!(
        plan.plain_ranges[input_len - 1],
        (input_len - 1, input_len),
        "the replaced tail keeps its input index"
    );
    assert_eq!(
        plan.plain_ranges[input_len],
        (input_len, input_len),
        "the appended fillskip is not the caller's"
    );
}

#[test]
fn an_empty_paragraph_is_one_empty_line() {
    let plan = break_paragraph(&[], &params(100), Shape::default(), None);
    assert_eq!(plan.nodes.len(), 2, "the INF penalty and the fillskip");
    assert!(matches!(plan.nodes[0], Node::Penalty(10_000)));
    assert!(matches!(plan.nodes[1], Node::Glue(_)));
    assert_eq!(plan.breaks.len(), 1);
    assert_eq!(plan.breaks[0].at, 2);
    assert!(plan.breaks[0].forced);
    assert_eq!(plan.plain_ranges, vec![(0, 0), (0, 0)]);
    assert_eq!(break_with(&[], &params(100)).len(), 1);
}

#[test]
fn a_line_range_keeps_the_last_lines_parfillskip() {
    let list = words(&[40, 40, 40], glue(0, 100, 0));
    let plan = break_paragraph(&list, &params(100), Shape::default(), None);
    assert_eq!(plan.breaks.len(), 2, "{:?}", plan.breaks);
    let previous = plan.breaks.get(plan.breaks.len() - 2);
    let last = plan.breaks.last().expect("a break");
    let range = plan.line_node_range(previous, last);
    assert_eq!(range.end, plan.nodes.len());
    assert!(
        matches!(plan.nodes[range.end - 1], Node::Glue(g) if g.stretch_order == Order::Fil),
        "the last line's material ends with the parfillskip"
    );
}

/// The width a line's nodes take.
fn width(nodes: &[Node]) -> Scaled {
    nodes.iter().map(|node| node.dims().width).sum()
}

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
fn rule_failure_a_formula_is_not_broken_or_hyphenated_1() {
    // Without `\mathon`/`\mathoff` the glue between the words is a
    // breakpoint, so a 45+10+45 line fits its 100 points exactly.  Inside a
    // formula the same break would not be legal, which is what the rule
    // above states; here it is, and the breaker takes it.
    let list = vec![
        word(45),
        glue(10, 10, 0),
        word(45),
        glue(10, 10, 0),
        word(45),
        glue(10, 10, 0),
        word(45),
    ];
    let p = params(100);
    let lines = break_lines(&list, &p, Shape::default(), None);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(width(&lines[0].nodes), 100 * PT, "{lines:?}");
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

#[test]
fn a_tag_does_not_change_where_the_paragraph_breaks() {
    let plan = |tagged: bool| {
        // Two 40-point words and their glue make the first line 80 wide;
        // the second line is the last word.  Tags around the second glue
        // must leave the breaks where they were.
        let mut list = vec![word(40), glue(0, 100, 0), word(40)];
        if tagged {
            list.push(Node::Tag(1));
        }
        list.push(glue(0, 100, 0));
        if tagged {
            list.push(Node::Tag(2));
        }
        list.push(word(40));
        break_paragraph(&list, &params(100), Shape::default(), None)
    };
    let plain = plan(false);
    let tagged = plan(true);
    assert_eq!(
        plain.breaks.len(),
        tagged.breaks.len(),
        "a tag creates no breakpoint"
    );
    assert_eq!(plain.breaks.len(), 2, "one line break and the end");
    assert_eq!(plain.breaks[0].at, 3, "the second glue");
    assert_eq!(tagged.breaks[0].at, 4, "the same glue, one tag later");
    let widths = |p: &BrokenParagraph| -> Vec<Scaled> {
        p.breaks
            .iter()
            .enumerate()
            .map(|(i, current)| {
                let previous = if i == 0 { None } else { Some(&p.breaks[i - 1]) };
                p.line_node_range(previous, current)
                    .map(|j| p.nodes[j].dims().width)
                    .sum()
            })
            .collect()
    };
    assert_eq!(widths(&plain), widths(&tagged), "the same line material");
}

#[test]
fn a_tag_between_a_normal_kern_and_a_glue_keeps_the_glue_breakpoint() {
    // A normal (untagged) kern is a legal predecessor for the glue after it,
    // so the breakpoint is the glue; a generic tag between them is
    // transparent and leaves that breakpoint in place.
    let plain = vec![
        word(40),
        glue(0, 100, 0),
        word(40),
        Node::kern(5 * PT),
        glue(0, 100, 0),
        word(40),
    ];
    let tagged = vec![
        word(40),
        glue(0, 100, 0),
        word(40),
        Node::kern(5 * PT),
        Node::Tag(8),
        glue(0, 100, 0),
        word(40),
    ];
    let a = break_paragraph(&plain, &params(100), Shape::default(), None);
    let b = break_paragraph(&tagged, &params(100), Shape::default(), None);
    assert_eq!(a.breaks.len(), 2, "the glue and the end");
    assert_eq!(b.breaks.len(), 2);
    assert_eq!(a.breaks[0].at, 4, "the glue after the normal kern");
    assert_eq!(b.breaks[0].at, 5, "the same glue, one tag later");
}

#[test]
fn an_explicit_kern_is_its_own_breakpoint_and_keeps_its_width_out_of_the_next_line() {
    let list = vec![
        word(40),
        glue(0, 100, 0),
        word(40),
        Node::Tag(KERN_TAG_EXPLICIT),
        Node::kern(5 * PT),
        glue(0, 100, 0),
        word(40),
    ];
    let plan = break_paragraph(&list, &params(100), Shape::default(), None);
    assert_eq!(plan.breaks.len(), 2, "{:?}", plan.breaks);
    assert_eq!(plan.breaks[0].at, 4, "the explicit kern, not the glue");
    let range = plan.line_node_range(Some(&plan.breaks[0]), &plan.breaks[1]);
    assert!(
        matches!(plan.nodes[range.start], Node::Glyph(_)),
        "the explicit kern and glue are pruned: {:?}",
        &plan.nodes[range.clone()]
    );

    // A normal kern before a glue is part of the line before the break, so
    // its width is not zeroed.
    let list = vec![
        word(95),
        Node::kern(5 * PT),
        glue(0, 100, 0),
        word(40),
    ];
    let lines = break_with(&list, &params(100));
    assert_eq!(lines.len(), 2);
    assert!(
        lines[0]
            .nodes
            .iter()
            .any(|node| matches!(node, Node::Kern(w) if *w == 5 * PT)),
        "{:?}",
        lines[0].nodes
    );
}

#[test]
fn line_start_pruning_discards_explicit_kerns_but_keeps_normal_and_accent_kerns() {
    let p = params(100);
    let split = |kern: Vec<Node>| {
        let mut list = vec![word(40), Node::penalty(-10_000)];
        list.extend(kern);
        list.push(word(40));
        let lines = break_with(&list, &p);
        assert_eq!(lines.len(), 2, "{lines:?}");
        lines[1].nodes.clone()
    };

    let normal = split(vec![Node::kern(5 * PT)]);
    assert!(
        normal
            .iter()
            .any(|node| matches!(node, Node::Kern(w) if *w == 5 * PT)),
        "{normal:?}"
    );

    let explicit = split(vec![Node::Tag(KERN_TAG_EXPLICIT), Node::kern(5 * PT)]);
    assert!(
        !explicit
            .iter()
            .any(|node| matches!(node, Node::Tag(_) | Node::Kern(_))),
        "{explicit:?}"
    );

    let accent = split(vec![Node::Tag(KERN_TAG_ACCENT), Node::kern(5 * PT)]);
    assert!(
        matches!(accent.first(), Some(Node::Tag(tag)) if *tag == KERN_TAG_ACCENT),
        "{accent:?}"
    );
    assert!(
        matches!(accent.get(1), Some(Node::Kern(w)) if *w == 5 * PT),
        "{accent:?}"
    );
}

#[test]
fn equal_glyphs_keep_their_tags_on_the_right_lines() {
    // Every word is the same glyph, so the tags are the only identity; a
    // tag between two words belongs to the line its neighbours are on.
    let list = vec![
        word(40),
        glue(0, 100, 0),
        word(40),
        Node::Tag(1),
        glue(0, 100, 0),
        word(40),
        Node::Tag(2),
        glue(0, 100, 0),
        word(40),
    ];
    let plan = break_paragraph(&list, &params(100), Shape::default(), None);
    assert_eq!(plan.breaks.len(), 2, "two lines: {:?}", plan.breaks);
    let mut seen = Vec::new();
    for (line, current) in plan.breaks.iter().enumerate() {
        let previous = if line == 0 { None } else { Some(&plan.breaks[line - 1]) };
        let range = plan.line_node_range(previous, current);
        for (i, node) in plan.nodes.iter().enumerate() {
            if let Node::Tag(id) = node {
                if range.contains(&i) {
                    seen.push((*id, line));
                }
            }
        }
    }
    assert_eq!(seen, vec![(1, 0), (2, 1)], "each tag on its own line");
}

#[test]
fn a_tag_at_the_start_does_not_change_the_paragraph() {
    // The leading glue is the paragraph's first node; a tag before it must
    // leave the breaks and the line material as they were.
    let plain = vec![glue(0, 100, 0), word(40), glue(0, 100, 0), word(40)];
    let tagged = vec![
        Node::Tag(1),
        glue(0, 100, 0),
        word(40),
        glue(0, 100, 0),
        word(40),
    ];
    let a = break_lines(&plain, &params(100), Shape::default(), None);
    let b = break_lines(&tagged, &params(100), Shape::default(), None);
    assert_eq!(a.len(), b.len());
    let widths = |lines: &[Line]| -> Vec<Scaled> {
        lines
            .iter()
            .map(|line| line.nodes.iter().map(|node| node.dims().width).sum())
            .collect()
    };
    assert_eq!(widths(&a), widths(&b));
}


/// The direction markers of a line, in order.
fn markers(nodes: &[Node]) -> Vec<DirKind> {
    nodes
        .iter()
        .filter_map(|node| match node {
            Node::Dir(kind) => Some(*kind),
            _ => None,
        })
        .collect()
}

#[test]
fn rule_success_a_direction_run_is_closed_at_every_line_boundary() {
    // Three 40 point words in a 100 point line break into two lines.  A
    // `\\beginR` that opens on the first line and a `\\endR` that closes on
    // the second leaves each line a self-contained run: the first ends with
    // `\\endR`, the second opens with `\\beginR` (etex.ch:3838-3845).
    let mut p = params(100);
    p.text_direction = true;
    let list = vec![
        Node::Dir(DirKind::BeginR),
        word(40),
        glue(0, 100, 0),
        word(40),
        glue(0, 100, 0),
        word(40),
        Node::Dir(DirKind::EndR),
    ];
    let lines = break_with(&list, &p);
    assert_eq!(lines.len(), 2);
    assert_eq!(
        markers(&lines[0].nodes),
        vec![DirKind::BeginR, DirKind::EndR]
    );
    assert_eq!(
        markers(&lines[1].nodes),
        vec![DirKind::BeginR, DirKind::EndR]
    );
}

#[test]
fn rule_failure_a_direction_run_is_closed_at_every_line_boundary_1() {
    // With `\\TeXXeTstate` off no marker is synthesised at the break.
    let p = params(100);
    let list = vec![
        Node::Dir(DirKind::BeginR),
        word(40),
        glue(0, 100, 0),
        word(40),
        glue(0, 100, 0),
        word(40),
        Node::Dir(DirKind::EndR),
    ];
    let lines = break_with(&list, &p);
    assert_eq!(lines.len(), 2);
    assert_eq!(markers(&lines[0].nodes), vec![DirKind::BeginR]);
    assert_eq!(markers(&lines[1].nodes), vec![DirKind::EndR]);
}

#[test]
fn rule_success_a_formula_spanning_a_line_break_opens_and_closes_with_markers() {
    // A forced break inside a formula: the first line closes the formula
    // material with `\\endM` and the second opens with `\\beginM`, so the
    // formula reads as one piece when the lines are unboxed (etex.ch:3838).
    let mut p = params(100);
    p.text_direction = true;
    let list = vec![
        Node::Math(MathNode {
            before: true,
            width: 0,
        }),
        word(40),
        Node::penalty(-10_000),
        word(40),
        Node::Math(MathNode {
            before: false,
            width: 0,
        }),
    ];
    let lines = break_with(&list, &p);
    assert_eq!(lines.len(), 2);
    assert_eq!(markers(&lines[0].nodes), vec![DirKind::EndM]);
    assert_eq!(markers(&lines[1].nodes), vec![DirKind::BeginM]);
}

#[test]
fn rule_failure_a_formula_spanning_a_line_break_opens_and_closes_with_markers_1() {
    // Without the switch the formula markers are not supplied.
    let p = params(100);
    let list = vec![
        Node::Math(MathNode {
            before: true,
            width: 0,
        }),
        word(40),
        Node::penalty(-10_000),
        word(40),
        Node::Math(MathNode {
            before: false,
            width: 0,
        }),
    ];
    let lines = break_with(&list, &p);
    assert_eq!(lines.len(), 2);
    assert!(markers(&lines[0].nodes).is_empty());
    assert!(markers(&lines[1].nodes).is_empty());
}

/// A paragraph with every kind of node the breaker builds lines from.
fn mixed_paragraph() -> Vec<Node> {
    vec![
        Node::Tag(9),
        Node::Dir(DirKind::BeginR),
        word(45),
        Node::disc(vec![word(1)], vec![word(2)], vec![word(3)]),
        Node::Tag(4),
        glue(10, 30, 2),
        word(35),
        Node::kern(5 * PT),
        glue(10, 30, 2),
        Node::penalty(0),
        word(40),
        Node::Math(MathNode {
            before: true,
            width: 0,
        }),
        word(25),
        Node::Math(MathNode {
            before: false,
            width: 0,
        }),
        Node::Dir(DirKind::EndR),
    ]
}

fn line_parts(lines: &[Line]) -> Vec<(Vec<Node>, i32, bool, bool)> {
    lines
        .iter()
        .map(|line| {
            (
                line.nodes.clone(),
                line.badness,
                line.overfull,
                line.hyphenated,
            )
        })
        .collect()
}

#[test]
fn owned_entry_points_match_the_borrowed_ones() {
    let mut p = params(100);
    p.left_skip = Glue::new(3 * PT, 0, 0);
    p.right_skip = Glue::new(2 * PT, PT, 0);
    p.pretolerance = -1;
    p.tolerance = 10_000;
    p.text_direction = true;
    p.last_line_fit = 500;
    let list = mixed_paragraph();

    let borrowed = break_paragraph(&list, &p, Shape::default(), None);
    let owned = break_paragraph_owned(list.clone(), &p, Shape::default(), None);
    assert_eq!(owned.nodes, borrowed.nodes);
    assert_eq!(owned.breaks, borrowed.breaks);
    assert_eq!(owned.plain_ranges, borrowed.plain_ranges);

    let borrowed = break_lines(&list, &p, Shape::default(), None);
    let owned = break_lines_owned(list, &p, Shape::default(), None);
    assert_eq!(line_parts(&owned), line_parts(&borrowed));
}

#[test]
fn a_chosen_discretionary_opens_the_next_line_with_its_post_text() {
    let mut p = stretchable(100);
    p.hyphen_penalty = 0;
    p.ex_hyphen_penalty = 0;
    let list = vec![
        word(40),
        Node::disc(vec![word(1)], vec![word(2)], vec![word(3)]),
        word(40),
    ];
    let lines = break_with(&list, &p);
    assert_eq!(lines.len(), 2, "{lines:?}");
    let glyph_widths = |line: &Line| -> Vec<Scaled> {
        line.nodes
            .iter()
            .filter_map(|node| match node {
                Node::Glyph(g) => Some(g.dims.width),
                _ => None,
            })
            .collect()
    };
    assert_eq!(
        glyph_widths(&lines[0]),
        vec![40 * PT, PT],
        "the pre-break text closes the first line: {:?}",
        lines[0].nodes
    );
    assert_eq!(
        glyph_widths(&lines[1]),
        vec![2 * PT, 40 * PT],
        "the post-break text opens the second line: {:?}",
        lines[1].nodes
    );
    assert!(lines[0].hyphenated);
}

#[test]
fn an_unchosen_discretionary_keeps_its_replacement_text() {
    let p = params(1000);
    let list = vec![
        word(40),
        Node::disc(vec![word(1)], vec![word(2)], vec![word(3)]),
        word(40),
    ];
    let lines = break_with(&list, &p);
    assert_eq!(lines.len(), 1, "{lines:?}");
    let widths: Vec<Scaled> = lines[0]
        .nodes
        .iter()
        .filter_map(|node| match node {
            Node::Glyph(g) => Some(g.dims.width),
            _ => None,
        })
        .collect();
    assert_eq!(widths, vec![40 * PT, 3 * PT, 40 * PT]);
    assert!(!lines[0].hyphenated);
}

// ----------------------------------------------------------------
// \looseness and line-number classes
// ----------------------------------------------------------------

#[test]
fn looseness_selects_fewer_and_more_lines() {
    // Six 10pt words with glue that can shrink by 2pt each.  At 50pt the
    // fewest-demerits solution is two lines (5 + 1: the one-line solution
    // must shrink every glue fully and pays badness 100).  A negative
    // \looseness takes that one-line path, a positive one adds a line.
    // The reference pdftex gives prevgraf 1, 2, 3 for looseness -1, 0, 1.
    let list = words(&[10, 10, 10, 10, 10, 10], glue(0, 0, 2));
    let mut p = params(50);
    p.pretolerance = -1;
    p.tolerance = 10_000;
    assert_eq!(
        break_lines_with_looseness(&list, &p, Shape::default(), None, -1).len(),
        1
    );
    assert_eq!(
        break_lines_with_looseness(&list, &p, Shape::default(), None, 0).len(),
        2
    );
    assert_eq!(
        break_lines_with_looseness(&list, &p, Shape::default(), None, 1).len(),
        3
    );
    let plan = break_paragraph_looseness(&list, &p, Shape::default(), None, 1);
    assert_eq!(plan.breaks.len(), 3);
    let owned = break_paragraph_owned(list, &p, Shape::default(), None);
    assert_eq!(owned.breaks.len(), 2, "the default entry point is looseness 0");
}

#[test]
fn parshape_keeps_a_line_number_class_per_width() {
    // Line lengths 40pt, 50pt, then 80pt for every later line.  Zero-width
    // 30pt words: the first two lines fit one word each, later lines two.
    // The reference pdftex sets 8 words in 5 lines (1, 1, 2, 2, 2).
    let mut list = Vec::new();
    for i in 0..8 {
        if i > 0 {
            list.push(glue(0, 0, 0));
        }
        list.push(word(30));
    }
    let mut p = params(90);
    p.pretolerance = -1;
    p.tolerance = 10_000;
    let shape_lines = [(0, 40 * PT), (0, 50 * PT), (0, 80 * PT)];
    let shape = Shape {
        lines: &shape_lines,
        hang_after: 0,
        hang_indent: 0,
    };
    let lines = break_lines(&list, &p, shape, None);
    let counts: Vec<usize> = lines.iter().map(glyphs).collect();
    assert_eq!(counts, vec![1, 1, 2, 2, 2], "{lines:?}");
    for line in &lines[..4] {
        assert_eq!(line.badness, 10_000, "underfull at its own shape width");
    }
    assert_eq!(lines[4].badness, 0, "the last line has \\parfillskip");
}
