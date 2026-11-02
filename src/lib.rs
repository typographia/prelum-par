//! M1: breaking a paragraph into lines.
//!
//! "line_break" (tex.web:16054) and "try_break" (tex.web:16364).  The breaker
//! appends \parfillskip, chooses the breaks with the fewest demerits, and
//! returns the lines it found.
//!
//! TeX keeps the search incremental, with delta nodes standing for distances
//! from the current position.  This crate runs the same shortest-path search
//! over all pairs of breakpoints: the delta nodes are a memory trick, and the
//! chosen path is the same.

use prelum_box::{Glue, Node, Order, Scaled};
use prelum_hyphen::Hyphenation;

/// The paragraph parameters "line_break" reads (tex.web:16054).
#[derive(Clone, Copy, Debug)]
pub struct Params {
    /// \hsize: every line is this wide, until \parshape exists.
    pub width: Scaled,
    /// \parfillskip: closes the last line, so that it may be short.
    pub par_fillskip: Glue,
    /// \leftskip: put at the left of every line but the first.
    pub left_skip: Glue,
    /// \rightskip: put at the right of every line.
    pub right_skip: Glue,
    /// \pretolerance: the first pass allows no hyphenation.
    pub pretolerance: i32,
    /// \tolerance: the second and third passes.
    pub tolerance: i32,
    /// \linepenalty.
    pub line_penalty: i32,
    /// \hyphenpenalty, for an explicit discretionary.
    pub hyphen_penalty: i32,
    /// \exhyphenpenalty, for a break after an explicit hyphen.
    pub ex_hyphen_penalty: i32,
    /// \adjdemerits, when the fitness class changes by more than one.
    pub adj_demerits: i32,
    /// \doublehyphendemerits, for two hyphenated lines in a row.
    pub double_hyphen_demerits: i32,
    /// \finalhyphendemerits, for a hyphenated last line.
    pub final_hyphen_demerits: i32,
    /// \emergencystretch, added to every line in the last pass.
    pub emergency_stretch: Scaled,
}

/// What "hyphenate" needs to find the hyphen points of a word
/// (tex.web:17558).
#[derive(Clone, Debug)]
pub struct Hyphenator<'a> {
    /// The pattern tables, filled by "\patterns" and "\hyphenation".
    pub table: &'a Hyphenation,
    /// "\lccode": the letter a character stands for, or 0 for none.
    pub lccode: &'a [u8; 256],
    /// "\language": which pattern table to use.
    pub language: u8,
    /// "\lefthyphenmin" and "\righthyphenmin".
    pub left: u8,
    pub right: u8,
    /// The hyphen glyph, put in the pre-break text.
    pub hyphen: Node,
}

/// One line, with what the rest of the paragraph builder needs to know.
#[derive(Clone, Debug)]
pub struct Line {
    /// The nodes of the line, ready to be packed to the paragraph width.
    pub nodes: Vec<Node>,
    /// The line's badness, 0..=10000 (10001 when it cannot shrink enough).
    pub badness: i32,
    /// The line is wider than the paragraph even with all its shrink used.
    pub overfull: bool,
    /// The break ended a discretionary, so the line is hyphenated.
    pub hyphenated: bool,
}

/// "inf_bad" (tex.web:2335).
const INF_BAD: i32 = 10_000;
/// "awful_bad" (tex.web:16436).
const AWFUL_BAD: i64 = 0x3FFF_FFFF;
/// "eject_penalty": a forced break (tex.web:2331).
const EJECT_PENALTY: i32 = -10_000;
/// "inf_penalty": a break that is never taken (tex.web:2331).
const INF_PENALTY: i32 = 10_000;

/// The fitness classes, in the order tex.web numbers them.
const VERY_LOOSE: usize = 0;
const LOOSE: usize = 1;
const DECENT: usize = 2;
const TIGHT: usize = 3;

/// The widths of a run of nodes.
#[derive(Clone, Copy, Default, Debug)]
struct Sums {
    width: i64,
    stretch: [i64; 4],
    shrink: i64,
}

impl Sums {
    fn add(&mut self, other: Sums) {
        self.width += other.width;
        for (a, b) in self.stretch.iter_mut().zip(other.stretch) {
            *a += b;
        }
        self.shrink += other.shrink;
    }

    fn sub(&mut self, other: Sums) {
        self.width -= other.width;
        for (a, b) in self.stretch.iter_mut().zip(other.stretch) {
            *a -= b;
        }
        self.shrink -= other.shrink;
    }

    fn normal_stretch(&self) -> i64 {
        self.stretch[Order::Normal.index()]
    }

    /// Whether the run has stretch of order fil or above.
    fn infinite(&self) -> bool {
        self.stretch[Order::Fil.index()] != 0
            || self.stretch[Order::Fill.index()] != 0
            || self.stretch[Order::Filll.index()] != 0
    }
}

fn glue_sums(g: &Glue) -> Sums {
    let mut s = Sums {
        width: i64::from(g.width),
        shrink: i64::from(g.shrink),
        ..Sums::default()
    };
    s.stretch[g.stretch_order.index()] += i64::from(g.stretch);
    s
}

/// The width, stretch and shrink a node contributes to a line.  A
/// discretionary counts as its replacement text, the material that is set
/// when no break is taken.
fn node_sums(n: &Node) -> Sums {
    match n {
        Node::Glue(g) => glue_sums(g),
        Node::Kern(w) => Sums {
            width: i64::from(*w),
            ..Sums::default()
        },
        Node::Discretionary(d) => list_sums(&d.replace),
        other => Sums {
            width: i64::from(other.dims().width),
            ..Sums::default()
        },
    }
}

fn list_sums(list: &[Node]) -> Sums {
    let mut s = Sums::default();
    for n in list {
        s.add(node_sums(n));
    }
    s
}

/// Whether a node is discarded at the start of a line after a break
/// (tex.web:17290).
fn discardable(n: &Node) -> bool {
    matches!(n, Node::Glue(_) | Node::Kern(_) | Node::Penalty(_))
}

/// A legal breakpoint.
#[derive(Clone, Copy, Debug)]
struct Break {
    /// The index of the node at the break; list.len() is the forced end.
    at: usize,
    /// The penalty of the break, 0 for glue, kern and discretionary.
    penalty: i32,
    /// The break is at a discretionary, so the line is hyphenated.
    flagged: bool,
    /// The break is forced: no line may run across it.
    forced: bool,
}

fn breaks_of(list: &[Node], hyphenate: bool) -> Vec<Break> {
    let mut breaks = Vec::new();
    for (i, node) in list.iter().enumerate() {
        match node {
            Node::Glue(_) => {
                // Legal unless the previous node was itself discardable.
                if i == 0 || !discardable(&list[i - 1]) {
                    breaks.push(Break {
                        at: i,
                        penalty: 0,
                        flagged: false,
                        forced: false,
                    });
                }
            }
            Node::Penalty(p) => {
                if *p < INF_PENALTY {
                    breaks.push(Break {
                        at: i,
                        penalty: *p,
                        flagged: false,
                        forced: *p <= EJECT_PENALTY,
                    });
                }
            }
            Node::Kern(_) => {
                if matches!(list.get(i + 1), Some(Node::Glue(_))) {
                    breaks.push(Break {
                        at: i,
                        penalty: 0,
                        flagged: false,
                        forced: false,
                    });
                }
            }
            Node::Discretionary(_) if hyphenate => breaks.push(Break {
                at: i,
                penalty: 0,
                flagged: true,
                forced: false,
            }),
            _ => {}
        }
    }
    // The paragraph always ends with a forced break (tex.web:17198).
    breaks.push(Break {
        at: list.len(),
        penalty: EJECT_PENALTY,
        flagged: false,
        forced: true,
    });
    breaks
}

/// "badness" (tex.web:16280).
fn badness(t: i64, s: i64) -> i32 {
    if t == 0 {
        return 0;
    }
    if s <= 0 {
        return INF_BAD;
    }
    let r = if t <= 7_230_584 {
        t * 297 / s
    } else if s >= 1_663_497 {
        t / (s / 297)
    } else {
        t
    };
    if r > 1290 {
        INF_BAD
    } else {
        // r^3 / 2^18, rounded to the nearest integer (tex.web:2346).
        ((r * r * r + 131_072) / 262_144) as i32
    }
}

/// The badness and fitness class of a line that is "shortfall" away from the
/// target width (tex.web:16790).
fn badness_and_fit(shortfall: i64, sums: &Sums) -> (i32, usize) {
    if shortfall > 0 {
        if sums.infinite() {
            return (0, DECENT);
        }
        let stretch = sums.normal_stretch();
        if shortfall > 7_230_584 && stretch < 1_663_497 {
            return (INF_BAD, VERY_LOOSE);
        }
        let b = badness(shortfall, stretch);
        let fit = if b > 99 {
            VERY_LOOSE
        } else if b > 12 {
            LOOSE
        } else {
            DECENT
        };
        (b, fit)
    } else if -shortfall > sums.shrink {
        (INF_BAD + 1, TIGHT)
    } else {
        let b = badness(-shortfall, sums.shrink);
        (b, if b > 12 { TIGHT } else { DECENT })
    }
}

/// One way to end a line at a breakpoint.
#[derive(Clone, Copy, Debug)]
struct State {
    demerits: i64,
    /// The index in "states" of the state this one follows; 0 is the start.
    prev: usize,
    /// The fitness class of that state.
    prev_fit: usize,
    /// This line ended at a discretionary.
    flagged: bool,
}

/// The demerits of one line (tex.web:16900).
fn demerits(
    params: &Params,
    b: i32,
    fit: usize,
    prev_fit: usize,
    brk: &Break,
    last: bool,
    prev_flagged: bool,
) -> i64 {
    let mut d = i64::from(params.line_penalty + b);
    d = if d.abs() >= 10_000 {
        100_000_000
    } else {
        d * d
    };
    if brk.penalty != 0 {
        let p = i64::from(brk.penalty);
        if brk.penalty > 0 {
            d += p * p;
        } else if brk.penalty > EJECT_PENALTY {
            d -= p * p;
        }
    }
    if brk.flagged && prev_flagged {
        d += if last {
            i64::from(params.final_hyphen_demerits)
        } else {
            i64::from(params.double_hyphen_demerits)
        };
    }
    if fit.abs_diff(prev_fit) > 1 {
        d += i64::from(params.adj_demerits);
    }
    d
}

/// The paragraph as "line_break" sees it: \parfillskip appended, and the glue
/// before it turned into an infinite penalty (tex.web:16078).
fn with_parfillskip(list: &[Node], fillskip: Glue) -> Vec<Node> {
    let mut paragraph = list.to_vec();
    match paragraph.last_mut() {
        // The tail glue is reused as the penalty node, so that the paragraph
        // does not end with a breakpoint.
        Some(node @ Node::Glue(_)) => *node = Node::penalty(INF_PENALTY),
        _ => paragraph.push(Node::penalty(INF_PENALTY)),
    }
    paragraph.push(Node::glue(fillskip));
    paragraph
}

/// The first node of a line that starts just after break "from"
/// (tex.web:17290).
fn line_start(list: &[Node], from: Option<usize>) -> usize {
    let mut i = match from {
        Some(at) => at + 1,
        None => 0,
    };
    while i < list.len() && discardable(&list[i]) {
        i += 1;
    }
    i
}

/// Run one pass of "line_break".  Returns the node indices of the chosen
/// breaks, or None when the pass finds no feasible line sequence.
fn run_pass(
    list: &[Node],
    params: &Params,
    threshold: i32,
    hyphenate: bool,
    final_pass: bool,
    extra_stretch: i64,
) -> Option<Vec<usize>> {
    let breaks = breaks_of(list, hyphenate);
    let n = list.len();

    // Prefix sums over the list, with a discretionary counted as its
    // replacement text.
    let mut prefix = Vec::with_capacity(n + 1);
    let mut running = Sums::default();
    prefix.push(running);
    for node in list {
        running.add(node_sums(node));
        prefix.push(running);
    }

    // What a break adds to the line before it and to the line after it.
    let disc_sums = |at: usize, pre: bool| -> Sums {
        match list.get(at) {
            Some(Node::Discretionary(d)) => list_sums(if pre { &d.pre } else { &d.post }),
            _ => Sums::default(),
        }
    };
    let pre_sums: Vec<Sums> = breaks.iter().map(|b| disc_sums(b.at, true)).collect();
    let post_sums: Vec<Sums> = breaks.iter().map(|b| disc_sums(b.at, false)).collect();

    // The line from break "from" to break "to".
    let segment = |from: Option<usize>, to: usize, post: Sums, pre: Sums| -> Sums {
        let mut s = post;
        let start = line_start(list, from);
        if start < to {
            let mut span = prefix[to];
            span.sub(prefix[start]);
            s.add(span);
        }
        s.add(pre);
        s
    };

    // states[0] is the start of the paragraph; states[j + 1] is break j.
    let mut states: Vec<[Option<State>; 4]> = vec![[None; 4]; breaks.len() + 1];
    states[0][DECENT] = Some(State {
        demerits: 0,
        prev: 0,
        prev_fit: DECENT,
        flagged: false,
    });
    let mut active: Vec<usize> = vec![0];

    for (j, brk) in breaks.iter().enumerate() {
        let mut here: [Option<State>; 4] = [None; 4];
        let mut any = false;
        let mut dead = Vec::new();
        let single = active.len() == 1;

        for &a in &active {
            // "a" indexes states; the line starts after that break's node.
            let from = if a == 0 { None } else { Some(breaks[a - 1].at) };
            let post = if a == 0 {
                Sums::default()
            } else {
                post_sums[a - 1]
            };
            let mut seg = segment(from, brk.at, post, pre_sums[j]);
            seg.stretch[Order::Normal.index()] += extra_stretch;

            let shortfall = i64::from(params.width) - seg.width;
            let (b, fit) = badness_and_fit(shortfall, &seg);

            // An overfull line, or a forced break, ends the life of the
            // breakpoint it started from: later lines from there can only be
            // worse (tex.web:16769).
            let mut artificial = false;
            if b > INF_BAD || brk.forced {
                if final_pass && !any && single {
                    // Do not lose touch with the breaks already found.
                    artificial = true;
                } else if b > threshold {
                    dead.push(a);
                    continue;
                }
                dead.push(a);
            } else if b > threshold {
                continue;
            }

            for (prev_fit, state) in states[a].iter().enumerate() {
                let Some(state) = state else { continue };
                let d = if artificial {
                    0
                } else {
                    demerits(params, b, fit, prev_fit, brk, brk.at == n, state.flagged)
                };
                let total = (state.demerits + d).min(AWFUL_BAD);
                if here[fit].map_or(true, |s| total <= s.demerits) {
                    here[fit] = Some(State {
                        demerits: total,
                        prev: a,
                        prev_fit,
                        flagged: brk.flagged,
                    });
                }
                any = true;
            }
        }

        active.retain(|a| !dead.contains(a));
        if any {
            states[j + 1] = here;
            active.push(j + 1);
        } else if active.is_empty() {
            // With no breakpoint left to start a line from, the pass is over
            // (tex.web:17000).
            return None;
        }
    }

    // Walk back from the best state at the last break.
    let last = breaks.len();
    let (_, mut state) = states[last]
        .iter()
        .enumerate()
        .filter_map(|(f, s)| s.map(|s| (f, s)))
        .min_by_key(|(_, s)| s.demerits)?;
    let mut path = vec![breaks[last - 1].at];
    let mut index = state.prev;
    let mut prev_fit = state.prev_fit;
    while index != 0 {
        path.push(breaks[index - 1].at);
        state = states[index][prev_fit].expect("a recorded state has a predecessor");
        index = state.prev;
        prev_fit = state.prev_fit;
    }
    path.reverse();
    Some(path)
}

/// Break a paragraph into lines, trying the passes of "line_break"
/// (tex.web:16987).
///
/// The first pass uses "\pretolerance" and no hyphenation; the second uses
/// "\tolerance" and the hyphenator; the third adds "\emergencystretch".  A
/// paragraph that fails all three is set with overfull lines.
#[must_use]
pub fn break_lines(list: &[Node], params: &Params, hyphenator: Option<&Hyphenator>) -> Vec<Line> {
    let plain = with_parfillskip(list, params.par_fillskip);
    let mut path = None;
    if params.pretolerance >= 0 {
        path = run_pass(&plain, params, params.pretolerance, false, false, 0);
    }
    // Hyphenation inserts a discretionary at every hyphen point of every
    // word, once, before the second pass looks for breaks.
    let hyphenated = hyphenator.map(|h| hyphenate_words(&plain, h));
    let broken = hyphenated.as_deref().unwrap_or(&plain);
    if path.is_none() {
        let final_pass = params.emergency_stretch <= 0;
        path = run_pass(broken, params, params.tolerance, true, final_pass, 0);
    }
    if path.is_none() {
        path = run_pass(
            broken,
            params,
            params.tolerance,
            true,
            true,
            i64::from(params.emergency_stretch),
        );
    }
    match path {
        Some(path) => build_lines(broken, &path, params),
        None => build_lines(&plain, &[plain.len()], params),
    }
}

/// "hyphenate" (tex.web:17558): put a discretionary at every hyphen point of
/// every word.
fn hyphenate_words(list: &[Node], h: &Hyphenator) -> Vec<Node> {
    let mut out = Vec::with_capacity(list.len());
    let mut i = 0;
    while i < list.len() {
        if !matches!(list[i], Node::Glyph(_)) {
            out.push(list[i].clone());
            i += 1;
            continue;
        }
        let start = i;
        while i < list.len() && matches!(list[i], Node::Glyph(_)) {
            i += 1;
        }
        hyphenate_run(&list[start..i], h, &mut out);
    }
    out
}

/// The letter a glyph stands for, or 0 when "\lccode" makes it no letter.
fn letter_of(node: &Node, lccode: &[u8; 256]) -> u8 {
    match node {
        Node::Glyph(g) if g.ch < 256 => lccode[g.ch as usize],
        _ => 0,
    }
}

/// Hyphenate the maximal runs of letters inside one run of glyphs.
fn hyphenate_run(run: &[Node], h: &Hyphenator, out: &mut Vec<Node>) {
    let mut i = 0;
    while i < run.len() {
        if letter_of(&run[i], h.lccode) == 0 {
            out.push(run[i].clone());
            i += 1;
            continue;
        }
        let start = i;
        while i < run.len() && letter_of(&run[i], h.lccode) != 0 {
            i += 1;
        }
        let word: Vec<u8> = run[start..i]
            .iter()
            .map(|n| letter_of(n, h.lccode))
            .collect();
        let points = h.table.hyphenate(h.language, &word, h.left, h.right);
        for (k, node) in run[start..i].iter().enumerate() {
            // A point is a gap: point k is between letters k - 1 and k.
            if k > 0 && points.contains(&(k as u8)) {
                out.push(Node::disc(vec![h.hyphen.clone()], Vec::new(), Vec::new()));
            }
            out.push(node.clone());
        }
    }
}

/// "post_line_break" (tex.web:17260): cut the list at the chosen breaks.
fn build_lines(list: &[Node], path: &[usize], params: &Params) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut from = None;
    for &end in path {
        let mut nodes = Vec::new();
        // The post-break text of a discretionary opens the line.
        if let Some(at) = from {
            if let Node::Discretionary(d) = &list[at] {
                nodes.extend(d.post.iter().cloned());
            }
        }
        let mut i = line_start(list, from);
        while i < end {
            match &list[i] {
                Node::Discretionary(d) => nodes.extend(d.replace.iter().cloned()),
                node => nodes.push(node.clone()),
            }
            i += 1;
        }
        // The pre-break text of the discretionary at the break closes it.
        if let Some(Node::Discretionary(d)) = list.get(end) {
            nodes.extend(d.pre.iter().cloned());
        }
        // \rightskip takes the place of the glue the break removed, and
        // \leftskip opens every line but the first (tex.web:17380).
        nodes.push(Node::glue(params.right_skip));
        if from.is_some() && params.left_skip != Glue::ZERO {
            nodes.insert(0, Node::glue(params.left_skip));
        }
        let sums = list_sums(&nodes);
        let shortfall = i64::from(params.width) - sums.width;
        let (badness, _) = badness_and_fit(shortfall, &sums);
        lines.push(Line {
            nodes,
            badness,
            overfull: shortfall < 0 && -shortfall > sums.shrink,
            hyphenated: matches!(list.get(end), Some(Node::Discretionary(_))),
        });
        from = Some(end);
    }
    lines
}
