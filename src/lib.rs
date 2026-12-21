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

use prelum_box::{badness, Dimensions, DirKind, Glue, MathNode, Node, Order, Scaled};
#[cfg(feature = "hyphen")]
use prelum_font_tfm::{set_word, Piece, Tfm};
#[cfg(feature = "hyphen")]
use prelum_hyphen::Hyphenation;

/// The metrics the hyphenation pass reads when it has to re-set a word.
///
/// A break inside a ligature makes TeX delete the word's nodes and set them
/// again around the hyphen (tex.web:17622), which needs the lig/kern program.
#[cfg(feature = "hyphen")]
pub trait FontMetrics {
    /// The TFM of a font id, if the font has metrics.
    fn tfm(&self, font: u16) -> Option<&Tfm>;

    /// The font's `\hyphenchar`: the character a hyphen break inserts, or
    /// None when it is negative or above 255, which forbids hyphenation in
    /// that font (tex.web:17558).
    fn hyphen_char(&self, font: u16) -> Option<u32>;
}

/// Set a run of characters again, for a native word a hyphen breaks.
///
/// XeTeX splits a native word at a hyphen point and measures both halves
/// again (xetex.web:21590-21600), which needs the shaper: the characters on
/// either side of the break are not the glyphs that were there before it.
#[cfg(feature = "hyphen")]
pub trait Reshape {
    /// Set `chars` in `font`, or None when the font cannot be set.
    fn reshape(&self, font: u16, chars: &[u32]) -> Option<Node>;
}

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
    /// \lastlinefit: how much of the previous line's adjustment the last
    /// line inherits, in thousandths (etex.ch:6103).  Zero turns the
    /// algorithm off.
    pub last_line_fit: i32,
    /// Whether `\TeXXeTstate` is positive.  When it is, e-TeX's LR stack is
    /// kept across lines, so a line that starts or ends inside a formula or
    /// a direction run opens and closes with a marker of its own
    /// (etex.ch:3838-3845, 3916-3975).
    pub text_direction: bool,
}

/// The width and the indent of each line: `\parshape`, `\hangindent`, or
/// neither (tex.web:16677).
///
/// `\parshape` wins over `\hangindent`, and either one replaces the single
/// width `\hsize` gives.  The indent is not part of the line: TeX packs the
/// line to the width and shifts the box right by the indent
/// (tex.web:17433).
#[derive(Clone, Copy, Debug, Default)]
pub struct Shape<'a> {
    /// `\parshape`: the indent and width of each line.  The last entry
    /// applies to every line after it.
    pub lines: &'a [(Scaled, Scaled)],
    /// `\hangafter`: the last line the hanging indent applies to, or the
    /// first line it stops applying to when negative.
    pub hang_after: i32,
    /// `\hangindent`: how far the hanging lines are indented, and how much
    /// narrower they are.
    pub hang_indent: Scaled,
}

impl Shape<'_> {
    /// The indent and the width of line `line`, counting from one
    /// (tex.web:16743).
    #[must_use]
    pub fn at(&self, line: i32, hsize: Scaled) -> (Scaled, Scaled) {
        if !self.lines.is_empty() {
            let last = self.lines.len() - 1;
            let index = usize::try_from(line.max(1) - 1).unwrap_or(last).min(last);
            return self.lines[index];
        }
        if self.hang_indent == 0 {
            return (0, hsize);
        }
        // The hanging lines are indented by \hangindent and that much
        // narrower; a negative \hangindent indents by nothing but still
        // narrows the line (tex.web:16720).
        let indent = self.hang_indent.max(0);
        let width = hsize.saturating_sub(self.hang_indent.abs());
        let hanging = if self.hang_after < 0 {
            line <= self.hang_after.abs()
        } else {
            line > self.hang_after
        };
        if hanging {
            (indent, width)
        } else {
            (0, hsize)
        }
    }
}

/// What "hyphenate" needs to find the hyphen points of a word
/// (tex.web:17558).
#[cfg(feature = "hyphen")]
#[derive(Clone)]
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
    /// Where the metrics come from, when a word may be re-set.  Without it a
    /// break is only ever put between two nodes, never inside a ligature.
    pub metrics: Option<&'a dyn FontMetrics>,
    /// Where a native word is re-set after a break inside it.
    pub reshape: Option<&'a dyn Reshape>,
}

/// The hyphenator's type when the `hyphen` feature is off.
///
/// Uninhabited, so `Option<&Hyphenator>` and the `break_lines` signature
/// stay what they are and every call site passes `None`; no value can name
/// a hyphenator that does not exist in this build.
#[cfg(not(feature = "hyphen"))]
pub enum Hyphenator<'a> {
    #[doc(hidden)]
    Never(core::convert::Infallible, core::marker::PhantomData<&'a ()>),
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
/// (tex.web:17290: glue, to-be-discarded kerns, maths boundaries, penalties).
/// A leaders node is a glue node in TeX, so it goes with them.
fn discardable(n: &Node) -> bool {
    matches!(
        n,
        Node::Glue(_)
            | Node::Leaders(_)
            | Node::Kern(_)
            | Node::Penalty(_)
            | Node::Math(_)
            // A host's tag is a marker, not material: at the head of a line
            // it is pruned with the glue it sits in, like a whatsit's
            // neighbours, and it must not stop the pruning.
            | Node::Tag(_)
    )
}

/// Whether a break at the glue after this node is legal: TeX's
/// `precedes_break` (tex.web:3109).  A `\mathon`/`\mathoff` is not a legal
/// predecessor, nor is glue (leaders are glue), a kern or a penalty; a
/// character is.  A direction directive is a math node in e-TeX
/// (etex.ch:3880) and so is not a legal predecessor either.
fn precedes_break(n: &Node) -> bool {
    !matches!(
        n,
        Node::Math(_)
            | Node::Dir(_)
            | Node::Glue(_)
            | Node::Leaders(_)
            | Node::Kern(_)
            | Node::Penalty(_)
    )
}

/// Whether the next non-transparent node after `i` is glue.  A tag and a
/// direction directive are transparent to the kern and formula lookahead for
/// the same reason: neither takes room, and neither may change where the
/// paragraph breaks.
fn glue_follows(list: &[Node], i: usize) -> bool {
    list[i + 1..]
        .iter()
        .find(|node| !matches!(node, Node::Tag(_) | Node::Dir(_)))
        .is_some_and(|node| matches!(node, Node::Glue(_)))
}

/// A legal breakpoint.
#[derive(Clone, Copy, Debug)]
struct Breakpoint {
    /// The index of the node at the break; list.len() is the forced end.
    at: usize,
    /// The penalty of the break, 0 for glue, kern and discretionary.
    penalty: i32,
    /// The break is at a discretionary, so the line is hyphenated.
    flagged: bool,
    /// The break is forced: no line may run across it.
    forced: bool,
}

fn breaks_of(list: &[Node], params: &Params, hyphenate: bool) -> Vec<Breakpoint> {
    let mut breaks = Vec::new();
    // `auto_breaking` starts out true, is turned off by `\mathon` and on
    // again by `\mathoff` (tex.web:17084): no glue inside an inline formula
    // is a legal breakpoint.
    let mut auto_breaking = true;
    for (i, node) in list.iter().enumerate() {
        match node {
            Node::Math(m) => {
                // `math_node: begin auto_breaking := (subtype = after);
                // kern_break; end` (tex.web:17084).  At `\mathoff` the
                // following glue becomes a breakpoint at the math node
                // itself, because `precedes_break` would refuse it.
                auto_breaking = !m.before;
                if auto_breaking && glue_follows(list, i) {
                    breaks.push(Breakpoint {
                        at: i,
                        penalty: 0,
                        flagged: false,
                        forced: false,
                    });
                }
            }
            Node::Glue(_) => {
                // Legal unless the previous node cannot be one: not after
                // glue, a kern, a penalty or a formula's boundary.  A host's
                // tag is transparent here: the glue behaves as if the tag
                // were not in the list.
                let previous = list[..i]
                    .iter()
                    .rev()
                    .find(|node| !matches!(node, Node::Tag(_)));
                // All-tags-before (or nothing before) is the paragraph's
                // first glue, which is a breakpoint on its own.
                if auto_breaking && previous.map_or(i == 0, precedes_break) {
                    breaks.push(Breakpoint {
                        at: i,
                        penalty: 0,
                        flagged: false,
                        forced: false,
                    });
                }
            }
            Node::Penalty(p) => {
                if *p < INF_PENALTY {
                    breaks.push(Breakpoint {
                        at: i,
                        penalty: *p,
                        flagged: false,
                        forced: *p <= EJECT_PENALTY,
                    });
                }
            }
            Node::Kern(_) => {
                // `kern_break`: an explicit kern before glue is a breakpoint,
                // but not inside a formula (tex.web:17061).
                if auto_breaking && glue_follows(list, i) {
                    breaks.push(Breakpoint {
                        at: i,
                        penalty: 0,
                        flagged: false,
                        forced: false,
                    });
                }
            }
            // `try_break(ex_hyphen_penalty,hyphenated)` when the
            // discretionary has no pre-break text and `hyphen_penalty`
            // otherwise (tex.web:17130); both are penalties on the break, so
            // they enter the demerits squared.
            Node::Discretionary(d) if hyphenate => breaks.push(Breakpoint {
                at: i,
                penalty: if d.pre.is_empty() {
                    params.ex_hyphen_penalty
                } else {
                    params.hyphen_penalty
                },
                flagged: true,
                forced: false,
            }),
            _ => {}
        }
    }
    // The paragraph always ends with a forced break, and TeX calls that
    // break `hyphenated` (tex.web:17198): a hyphen at the end of the last
    // line pays `\finalhyphendemerits`, not `\doublehyphendemerits`.
    breaks.push(Breakpoint {
        at: list.len(),
        penalty: EJECT_PENALTY,
        flagged: true,
        forced: true,
    });
    breaks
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
    /// The number of the line that starts here, counting from one.  TeX keeps
    /// it on the active node (tex.web:16704); `\parshape` and `\hangindent`
    /// read it to decide how wide the next line is.
    line: i32,
    /// e-TeX's `active_short`: the shortfall of the line that ended here
    /// (etex.ch:6094).  Only `\lastlinefit` reads it.
    short: i64,
    /// e-TeX's `active_glue`: the stretch or shrink of that line.
    glue: i64,
}

/// The demerits of one line (tex.web:16900).
fn demerits(
    params: &Params,
    b: i32,
    fit: usize,
    prev_fit: usize,
    brk: &Breakpoint,
    last: bool,
    prev_flagged: bool,
) -> i64 {
    // The square, unless its absolute value is already large
    // (tex.web:16900).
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
    // Only the beginning of a line that follows a break is pruned
    // (tex.web:17296).  The paragraph's own first node is not: a paragraph
    // that begins with glue keeps it, which is what `\@dottedtocline`'s
    // `\hskip -\leftskip` and a `\leavevmode`-removed indent box leave
    // behind.
    let Some(at) = from else {
        return 0;
    };
    // A discretionary with post-break text opens the next line with it, and
    // TeX skips the pruning for that line (`post_disc_break`, tex.web:17278,
    // 17296).
    if matches!(list.get(at), Some(Node::Discretionary(d)) if !d.post.is_empty()) {
        return at + 1;
    }
    let mut i = at + 1;
    while i < list.len() && discardable(&list[i]) {
        i += 1;
    }
    i
}

/// Run one pass of "line_break".  Returns the node indices of the chosen
/// breaks, or None when the pass finds no feasible line sequence.
/// "max_dimen" (tex.web:8495).
const MAX_DIMEN: i64 = (1 << 30) - 1;

/// e-TeX's "fract" (etex.ch:5294): the integer nearest to `x*n/d`, or None
/// when it would exceed `max_answer` -- TeX's `arith_error`.
///
/// TeX simulates double precision because a scaled product can overflow a
/// 32-bit `integer`; `i128` holds the product exactly, so this computes the
/// same quotient without the bit loop.
fn fract(x: i64, n: i64, d: i64, max_answer: i64) -> Option<i64> {
    if d == 0 {
        return None;
    }
    let mut negative = false;
    let d = if d < 0 {
        negative = true;
        -d
    } else {
        d
    };
    let x = if x < 0 {
        negative = !negative;
        -x
    } else if x == 0 {
        return Some(0);
    } else {
        x
    };
    let n = if n < 0 {
        negative = !negative;
        -n
    } else {
        n
    };
    let whole = n / d;
    if whole > max_answer / x {
        return None;
    }
    let mut answer = whole * x;
    let mut n = n - whole * d;
    if n == 0 {
        return Some(if negative { -answer } else { answer });
    }
    let rest = x / d;
    if rest > (max_answer - answer) / n {
        return None;
    }
    answer += rest * n;
    let mut x = x - rest * d;
    if x == 0 {
        return Some(if negative { -answer } else { answer });
    }
    if x < n {
        core::mem::swap(&mut x, &mut n);
    }
    // floor(x*n/d + 1/2), all operands positive.
    let fraction =
        (2 * i128::from(x) * i128::from(n) + i128::from(d)) / (2 * i128::from(d));
    let fraction = i64::try_from(fraction).ok()?;
    if fraction > max_answer - answer {
        return None;
    }
    answer += fraction;
    Some(if negative { -answer } else { answer })
}

/// The e-TeX last-line adjustment (etex.ch:6141): the badness of the final
/// line when its stretch (or shrink) is made to continue the previous
/// line's adjustment.
///
/// `prev_short` and `prev_glue` are the `active_short` and `active_glue` of
/// the active node the last line starts from.  The third result is the
/// adjustment `g` the paragraph's `\parfillskip` is widened by.
fn last_line_adjustment(
    prev_short: i64,
    prev_glue: i64,
    shortfall: i64,
    seg: &Sums,
    fill_width: [i64; 3],
    last_line_fit: i32,
) -> Option<(i32, usize, i64)> {
    // The previous line was neither stretched nor shrunk, or was
    // infinitely bad.
    if prev_short == 0 || prev_glue <= 0 {
        return None;
    }
    // The line's infinite stretch must be the parfillskip's, exactly.
    if seg.stretch[Order::Fil.index()] != fill_width[0]
        || seg.stretch[Order::Fill.index()] != fill_width[1]
        || seg.stretch[Order::Filll.index()] != fill_width[2]
    {
        return None;
    }
    let mut g = if prev_short > 0 {
        seg.normal_stretch()
    } else {
        seg.shrink
    };
    if g <= 0 {
        return None;
    }
    let mut error = false;
    g = match fract(g, prev_short, prev_glue, MAX_DIMEN) {
        Some(value) => value,
        None => {
            error = true;
            0
        }
    };
    if last_line_fit < 1000 {
        g = match fract(g, i64::from(last_line_fit), 1000, MAX_DIMEN) {
            Some(value) => value,
            None => {
                error = true;
                0
            }
        };
    }
    if error {
        g = if prev_short > 0 {
            MAX_DIMEN + 1
        } else {
            -MAX_DIMEN
        };
    }
    if g > 0 {
        // Stretching.  The line is never asked to stretch further than its
        // own shortfall.
        if g > shortfall {
            g = shortfall;
        }
        if g > 7_230_584 && seg.normal_stretch() < 1_663_497 {
            return Some((INF_BAD, VERY_LOOSE, g));
        }
        let b = badness(g, seg.normal_stretch());
        let fit = if b > 99 {
            VERY_LOOSE
        } else if b > 12 {
            LOOSE
        } else {
            DECENT
        };
        Some((b, fit, g))
    } else if g < 0 {
        // Shrinking.
        if -g > seg.shrink {
            g = -seg.shrink;
        }
        let b = badness(-g, seg.shrink);
        let fit = if b > 12 { TIGHT } else { DECENT };
        Some((b, fit, g))
    } else {
        None
    }
}

/// One pass's chosen path, with the last line's adjustment.
struct Pass {
    path: Vec<usize>,
    /// `active_short` of the chosen last active node.
    short: i64,
    /// `active_glue` of the chosen last active node.
    glue: i64,
}

fn run_pass(
    list: &[Node],
    params: &Params,
    shape: Shape<'_>,
    threshold: i32,
    hyphenate: bool,
    final_pass: bool,
    extra_stretch: i64,
) -> Option<Pass> {
    // e-TeX's last-line adjustment needs the parfillskip to be the line's
    // only infinite stretch, and the empty line not to be infinitely
    // stretchable (etex.ch:6111).
    let mut do_last_line_fit = false;
    let mut fill_width = [0i64; 3];
    if params.last_line_fit > 0 {
        let par_fillskip = params.par_fillskip;
        let mut background = glue_sums(&params.left_skip);
        background.add(glue_sums(&params.right_skip));
        if par_fillskip.stretch > 0
            && par_fillskip.stretch_order != Order::Normal
            && background.stretch[Order::Fil.index()] == 0
            && background.stretch[Order::Fill.index()] == 0
            && background.stretch[Order::Filll.index()] == 0
        {
            do_last_line_fit = true;
            fill_width[par_fillskip.stretch_order.index() - 1] =
                i64::from(par_fillskip.stretch);
        }
    }
    let breaks = breaks_of(list, params, hyphenate);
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
        // The breakpoint standing for the beginning of the paragraph is
        // `unhyphenated` (tex.web:17032), so a hyphen at the end of the
        // first line pays no double-hyphen demerits.
        flagged: false,
        line: 1,
        short: 0,
        glue: 0,
    });
    let mut active: Vec<usize> = vec![0];

    for (j, brk) in breaks.iter().enumerate() {
        let mut here: [Option<State>; 4] = [None; 4];
        let mut any = false;
        let mut dead = Vec::new();
        // TeX walks the active list and deletes nodes as it goes; its
        // "do not lose touch with the breaks already found" rule fires for
        // the node that is both first and last of the survivors
        // (tex.web:16769: `link(r)=last_active` and `prev_r=active`).
        let last_active = active.last().copied();
        let mut survivor_before = false;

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
            // `\leftskip` and `\rightskip` are background glue
            // (tex.web:16310): every line carries them, the first included,
            // and the first carries `\parindent` on top of that as a real
            // node.  Leaving them out makes a line look narrower than it is,
            // so a paragraph inside a list or a table of contents breaks in
            // the wrong place.
            seg.add(glue_sums(&params.left_skip));
            seg.add(glue_sums(&params.right_skip));

            // `\parshape` and `\hangindent` make the line width depend on the
            // line number (tex.web:16743).  TeX keeps that number on each
            // active node; here the states at one break can only disagree
            // when a different number of lines reached it, and the shortest
            // path's count is the one used.
            let line = states[a]
                .iter()
                .flatten()
                .map(|state| state.line)
                .min()
                .unwrap_or(1);
            let (_, width) = shape.at(line, params.width);
            let shortfall = i64::from(width) - seg.width;
            let (base_b, base_fit) = badness_and_fit(shortfall, &seg);

            // An overfull line, or a forced break, ends the life of the
            // breakpoint it started from: later lines from there can only be
            // worse (tex.web:16769).
            let mut artificial = false;
            if base_b > INF_BAD || brk.forced {
                if final_pass && !any && Some(a) == last_active && !survivor_before {
                    // Do not lose touch with the breaks already found.
                    artificial = true;
                } else if base_b > threshold {
                    dead.push(a);
                    continue;
                }
                dead.push(a);
            } else if base_b > threshold
                && !(do_last_line_fit && brk.at == n && shortfall > 0 && seg.infinite())
            {
                survivor_before = true;
                continue;
            }

            for (prev_fit, state) in states[a].iter().enumerate() {
                let Some(state) = state else { continue };
                // e-TeX's last-line algorithm, in TeX's own order: the
                // special computation for the final line first, then the
                // ordinary badness, and the adjustment values stored beside
                // the fitness (etex.ch:6141, 6162, 6188).
                let (b, fit, short, glue) = if !do_last_line_fit {
                    (base_b, base_fit, 0, 0)
                } else if brk.at == n {
                    if shortfall > 0 && seg.infinite() {
                        match last_line_adjustment(
                            state.short,
                            state.glue,
                            shortfall,
                            &seg,
                            fill_width,
                            params.last_line_fit,
                        ) {
                            // The adjusted line keeps the real shortfall for
                            // the final parfillskip adjustment.
                            Some((b, fit, g)) => (b, fit, shortfall, g),
                            None => (0, DECENT, 0, 0),
                        }
                    } else {
                        // `if cur_p=null then shortfall:=0` (etex.ch:6189):
                        // an unadjusted last line stores nothing.
                        (base_b, base_fit, 0, 0)
                    }
                } else if shortfall > 0 && seg.infinite() {
                    // Infinite stretch and the algorithm on: the shortfall
                    // is not carried on the active node.
                    (0, DECENT, 0, 0)
                } else {
                    let glue = if shortfall > 0 {
                        seg.normal_stretch()
                    } else if shortfall < 0 {
                        seg.shrink
                    } else {
                        0
                    };
                    (base_b, base_fit, shortfall, glue)
                };
                if b > threshold && !artificial {
                    continue;
                }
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
                        line: line + 1,
                        short,
                        glue,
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
    let short = state.short;
    let glue = state.glue;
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
    Some(Pass { path, short, glue })
}

/// Break a paragraph into lines, trying the passes of "line_break"
/// (tex.web:16987).
///
/// The first pass uses "\pretolerance" and no hyphenation; the second uses
/// "\tolerance" and the hyphenator; the third adds "\emergencystretch".  A
/// paragraph that fails all three is set with overfull lines.
#[must_use]
pub fn break_lines(
    list: &[Node],
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
) -> Vec<Line> {
    break_lines_with_lr(list, params, shape, hyphenator, &[]).0
}

/// The same, carrying e-TeX's LR stack across a paragraph: the stack is the
/// open direction runs, outermost first, and a display that interrupts the
/// paragraph resumes with them still open (etex.ch:3916-3952).  The returned
/// stack is what the resumed paragraph starts from.
#[must_use]
pub fn break_lines_with_lr(
    list: &[Node],
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
    initial: &[DirKind],
) -> (Vec<Line>, Vec<DirKind>) {
    let plan = break_paragraph(list, params, shape, hyphenator);
    let path: Vec<usize> = plan.breaks.iter().map(|b| b.at).collect();
    let initial: Vec<LrOpen> = initial.iter().filter_map(|kind| LrOpen::from_kind(*kind)).collect();
    let (lines, lr) = build_lines(&plan.nodes, &path, params, &initial);
    (lines, lr.iter().map(|open| open.kind()).collect())
}

/// One chosen breakpoint, in `BrokenParagraph::nodes` coordinates.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Break {
    /// The index of the break node — a glue, a penalty or a discretionary —
    /// or `nodes.len()` for the final forced end, which has no node.
    pub at: usize,
    /// The break node is a discretionary, so the line ends with a hyphen.
    pub hyphenated: bool,
    /// An eject penalty, or the final end of the paragraph.
    pub forced: bool,
}

/// A paragraph the breaker has broken, with the positions it chose.
///
/// A host that maps lines back to its own items wants these indices rather
/// than the cloned `Line`s: equal glyphs are indistinguishable after a
/// clone, and hyphenation inserts nodes.  `plain_ranges` says where each
/// returned node came from in the caller's list.
pub struct BrokenParagraph {
    /// The list the indices refer to: the post-hyphenation list when a later
    /// pass found the breaks, otherwise the caller's list with the
    /// \parfillskip sentinel appended.
    pub nodes: Vec<Node>,
    /// The chosen breaks, in line order.  The last one is the forced end,
    /// at `nodes.len()`.
    pub breaks: Vec<Break>,
    /// One half-open range per node, into the caller's list.  An unchanged
    /// input node `i` maps to `(i, i + 1)`; a node hyphenation inserted, and
    /// the pieces of a word it re-set, map to the original word's range; the
    /// \parfillskip sentinel maps to `(list.len(), list.len())`.
    pub plain_ranges: Vec<(usize, usize)>,
}

impl BrokenParagraph {
    /// The nodes of one line: the unchanged material between two breaks,
    /// with the pruning `line_start` applies at the start of a line.
    #[must_use]
    pub fn line_node_range(
        &self,
        previous: Option<&Break>,
        current: &Break,
    ) -> std::ops::Range<usize> {
        let start = line_start(&self.nodes, previous.map(|b| b.at));
        start..current.at.min(self.nodes.len())
    }
}

/// Break a paragraph and report where, without building the lines.
///
/// The search is the one `break_lines` runs: `\pretolerance` without
/// hyphenation, then `\tolerance` with it, then the emergency pass.  See
/// `break_lines` for which list the returned indices number.
#[must_use]
pub fn break_paragraph(
    list: &[Node],
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
) -> BrokenParagraph {
    let input_len = list.len();
    let plain = with_parfillskip(list, params.par_fillskip);
    let mut pass = None;
    if params.pretolerance >= 0 {
        pass = run_pass(&plain, params, shape, params.pretolerance, false, false, 0);
    }
    // Hyphenation inserts a discretionary at every hyphen point of every
    // word, once, before the second pass looks for breaks.
    #[cfg(feature = "hyphen")]
    let hyphenated = hyphenator.map(|h| hyphenate_words(&plain, h));
    #[cfg(not(feature = "hyphen"))]
    let hyphenated: Option<(Vec<Node>, Vec<(usize, usize)>)> = {
        let _ = hyphenator;
        None
    };
    // The first pass numbers `plain`, so its path is built from `plain`; the
    // later passes number the hyphenated list when there is one.  Building
    // the lines from the wrong list cuts the last line short: its
    // \parfillskip is gone, so it is set with finite glue instead of fil.
    let mut nodes = plain;
    let mut recorded: Option<Vec<(usize, usize)>> = None;
    if let Some((broken, ranges)) = hyphenated {
        if pass.is_none() {
            nodes = broken;
            recorded = Some(ranges);
        }
    }
    if pass.is_none() {
        let final_pass = params.emergency_stretch <= 0;
        pass = run_pass(&nodes, params, shape, params.tolerance, true, final_pass, 0);
    }
    if pass.is_none() {
        pass = run_pass(
            &nodes,
            params,
            shape,
            params.tolerance,
            true,
            true,
            i64::from(params.emergency_stretch),
        );
    }
    let (path, short, glue) = pass.map_or_else(|| (vec![nodes.len()], 0, 0), |p| {
        (p.path, p.short, p.glue)
    });
    // e-TeX's `@<Adjust the final line of the paragraph@>` (etex.ch:6220):
    // the parfillskip is widened by the last line's shortfall less its
    // adjustment, and loses its infinite stretch, so the line is set to
    // that width (etex.ch:6220).  The node is the last of the list the
    // passes number -- the sentinel `with_parfillskip` appended.
    if short != 0 {
        if let Some(Node::Glue(fill)) = nodes.last_mut() {
            let delta = (short - glue)
                .clamp(i64::from(i32::MIN), i64::from(i32::MAX))
                as Scaled;
            fill.width = fill.width.saturating_add(delta);
            fill.stretch = 0;
        }
    }
    let breaks = path
        .iter()
        .map(|&at| Break {
            at,
            hyphenated: matches!(nodes.get(at), Some(Node::Discretionary(_))),
            forced: at == nodes.len()
                || matches!(nodes.get(at), Some(Node::Penalty(p)) if *p <= EJECT_PENALTY),
        })
        .collect();
    let plain_ranges = match recorded {
        Some(mut ranges) => {
            // The sentinel nodes are not the caller's: they map empty.
            for range in &mut ranges {
                if range.0 >= input_len {
                    *range = (input_len, input_len);
                }
            }
            ranges
        }
        None => (0..nodes.len())
            .map(|i| {
                if i < input_len {
                    (i, i + 1)
                } else {
                    (input_len, input_len)
                }
            })
            .collect(),
    };
    BrokenParagraph {
        nodes,
        breaks,
        plain_ranges,
    }
}

/// "hyphenate" (tex.web:17558): put a discretionary at every hyphen point of
/// every word.
///
/// At a glue the breaker hyphenates the word that follows it
/// (`@<Try to hyphenate the following word@>`, tex.web:17075).  The
/// paragraph's first word has no glue before it -- only the indent box --
/// so the first word is set whole.  `auto_breaking` is false inside an
/// inline formula (tex.web:17130), and TeX allows a normal kern and a
/// whatsit between the glue and the first letter (tex.web:17570); our kern
/// nodes carry no subtype, so every kern is taken as a normal one.
#[cfg(feature = "hyphen")]
fn hyphenate_words(
    list: &[Node],
    h: &Hyphenator,
) -> (Vec<Node>, Vec<(usize, usize)>) {
    let mut out = Vec::with_capacity(list.len());
    let mut ranges = Vec::with_capacity(list.len());
    let mut i = 0;
    let mut in_math = false;
    while i < list.len() {
        match &list[i] {
            Node::Math(m) => {
                in_math = m.before;
                out.push(list[i].clone());
                ranges.push((i, i + 1));
                i += 1;
            }
            Node::Dir(kind) => {
                // The markers `post_line_break` leaves in a built line are
                // formula boundaries too: an unboxed line re-hyphenates its
                // words from where the formula ended, not across it.
                match kind {
                    DirKind::BeginM => in_math = true,
                    DirKind::EndM => in_math = false,
                    _ => {}
                }
                out.push(list[i].clone());
                ranges.push((i, i + 1));
                i += 1;
            }
            Node::Glue(_) if !in_math => {
                out.push(list[i].clone());
                ranges.push((i, i + 1));
                i += 1;
                while let Some(node) = list.get(i) {
                    if matches!(
                        node,
                        Node::Kern(_)
                            | Node::Special(_)
                            | Node::Write(_)
                            | Node::SavePos
                            | Node::Tag(_)
                    ) {
                        out.push(node.clone());
                        ranges.push((i, i + 1));
                        i += 1;
                    } else {
                        break;
                    }
                }
                if list.get(i).is_some_and(is_letter_node) {
                    // The word runs to the last letter, and a normal kern
                    // between two letters is part of it (tex.web:17572).
                    // Stopping at that kern hyphenates "appro" and leaves
                    // "ximation" with no points at all -- which is exactly the
                    // choice that made tutorial-map/007 break "Approximation"
                    // after two letters.
                    let start = i;
                    let mut end = i;
                    while end < list.len() {
                        if is_letter_node(&list[end]) {
                            end += 1;
                        } else if matches!(list[end], Node::Kern(_))
                            && end + 1 < list.len()
                            && is_letter_node(&list[end + 1])
                        {
                            end += 1;
                        } else {
                            break;
                        }
                    }
                    i = end;
                    // Every node the run produces -- a hyphen, a re-set
                    // piece, or a character that stayed -- came from the
                    // whole word, so they all map to its range.
                    let before = out.len();
                    hyphenate_run(&list[start..end], h, &mut out);
                    for _ in before..out.len() {
                        ranges.push((start, end));
                    }
                }
            }
            node => {
                out.push(node.clone());
                ranges.push((i, i + 1));
                i += 1;
            }
        }
    }
    (out, ranges)
}

/// Whether a node can be part of a word: a character, or a ligature made of
/// characters.
#[cfg(feature = "hyphen")]
fn is_letter_node(node: &Node) -> bool {
    matches!(node, Node::Glyph(_) | Node::Ligature(_) | Node::Word(_))
}

/// The letter a node stands for, or 0 when "\lccode" makes it no letter.
///
/// A ligature is a letter when every character it replaced is one
/// (tex.web:17622).
#[cfg(feature = "hyphen")]
fn letter_of(node: &Node, lccode: &[u8; 256]) -> u8 {
    match node {
        Node::Glyph(g) if g.ch < 256 => lccode[g.ch as usize],
        Node::Ligature(l) => {
            let mut letter = 0;
            for &c in &l.components {
                let lc = lccode[usize::from(c)];
                if lc == 0 {
                    return 0;
                }
                if letter == 0 {
                    letter = lc;
                }
            }
            letter
        }
        // A native word is a letter when every character in it is one.
        Node::Word(w) => {
            let mut letter = 0;
            for &c in &w.chars {
                let Some(c) = usize::try_from(c).ok().filter(|c| *c < 256) else {
                    return 0;
                };
                let lc = lccode[c];
                if lc == 0 {
                    return 0;
                }
                if letter == 0 {
                    letter = lc;
                }
            }
            letter
        }
        _ => 0,
    }
}

/// Hyphenate the maximal runs of letters inside one run of nodes.
#[cfg(feature = "hyphen")]
fn hyphenate_run(run: &[Node], h: &Hyphenator, out: &mut Vec<Node>) {
    let mut i = 0;
    while i < run.len() {
        if letter_of(&run[i], h.lccode) == 0 {
            out.push(run[i].clone());
            i += 1;
            continue;
        }
        let start = i;
        // A word is its letters and the normal kerns between them: TeX skips
        // such a kern rather than ending the word at it (tex.web:17572,
        // `(type(s)=kern_node)and(subtype(s)=normal) then goto continue`).
        // Ending the word there hands the hyphenator a fragment -- "Comput"
        // of "Computational" -- and the fragment's few points are the ones
        // the breaker then has to choose from.
        let mut end = i;
        while end < run.len() {
            if letter_of(&run[end], h.lccode) != 0 {
                end += 1;
            } else if matches!(run[end], Node::Kern(_))
                && end + 1 < run.len()
                && letter_of(&run[end + 1], h.lccode) != 0
            {
                end += 1;
            } else {
                break;
            }
        }
        hyphenate_word(&run[start..end], h, out);
        i = end;
    }
}

/// One word: find its hyphen points and put a discretionary at each.
///
/// The characters of the word are the glyphs and, for a ligature, the
/// characters it replaced.  When a point falls inside a ligature the word has
/// to be set again around the hyphen, because a ligature that is broken is
/// not the same glyphs on both sides (tex.web:17622); otherwise the nodes are
/// kept and the hyphens go between them.
#[cfg(feature = "hyphen")]
fn hyphenate_word(nodes: &[Node], h: &Hyphenator, out: &mut Vec<Node>) {
    let mut chars: Vec<u32> = Vec::new();
    let mut starts: Vec<usize> = Vec::with_capacity(nodes.len());
    for node in nodes {
        starts.push(chars.len());
        match node {
            Node::Glyph(g) => chars.push(g.ch),
            Node::Ligature(l) => chars.extend(l.components.iter().map(|&c| u32::from(c))),
            Node::Word(w) => chars.extend(w.chars.iter().copied()),
            _ => {}
        }
    }
    let letters: Vec<u8> = chars
        .iter()
        .map(|&c| if c < 256 { h.lccode[c as usize] } else { 0 })
        .collect();
    // The table returns TeX's hyf array: a non-zero value at p means a break
    // between letter p - 1 and letter p, counted from one (tex.web:17558).
    let hyf = h.table.hyphenate(h.language, &letters, h.left, h.right);
    let points: Vec<u8> = (1..hyf.len())
        .filter(|&p| hyf[p] % 2 == 1)
        .map(|p| p as u8)
        .collect();
    if points.is_empty() {
        out.extend(nodes.iter().cloned());
        return;
    }
    // TeX inserts the hyphen of the word's own font, not the paragraph's
    // (tex.web:17558, `hyf_char:=hyphen_char[hf]`).
    let font = nodes.iter().find_map(|node| match node {
        Node::Glyph(g) => Some(g.font),
        Node::Ligature(l) => Some(l.font),
        Node::Word(w) => Some(w.font),
        _ => None,
    });
    let hyphen = match (font, h.metrics) {
        (Some(font), Some(metrics)) => match metrics.hyphen_char(font) {
            Some(ch) => match metrics
                .tfm(font)
                .and_then(|tfm| u16::try_from(ch).ok().and_then(|c| tfm.char_info(c)))
            {
                Some(info) => Node::glyph(
                    font,
                    ch,
                    Dimensions::new(info.width, info.height, info.depth),
                ),
                None => {
                    out.extend(nodes.iter().cloned());
                    return;
                }
            },
            // The font forbids hyphenation: \hyphenchar is negative.
            None => {
                out.extend(nodes.iter().cloned());
                return;
            }
        },
        _ => h.hyphen.clone(),
    };
    // A native word is one node, so a break inside it can only be made by
    // setting its two halves again (xetex.web:21590).
    if nodes.iter().any(|n| matches!(n, Node::Word(_))) {
        if let Some(reset) = reset_native(nodes, &chars, &points, h, &hyphen) {
            out.extend(reset);
        } else {
            out.extend(nodes.iter().cloned());
        }
        return;
    }
    // TeX deletes a hyphenated word and sets it again around each point, so
    // a discretionary replaces the lig/kern cut it sits in and the unbroken
    // word keeps every ligature and kern that crosses the point
    // (tex.web:17787, `reconstitute`).
    if let (Some(metrics), Some(font)) = (h.metrics, font) {
        if let Some(tfm) = metrics.tfm(font) {
            if let Some(reset) = reconstituted(tfm, font, &chars, &points, &hyphen) {
                out.extend(reset);
                return;
            }
        }
    }
    if nodes.iter().any(|n| matches!(n, Node::Ligature(_))) {
        if let Some(reset) = reset_word(nodes, &chars, &points, h, &hyphen) {
            out.extend(reset);
            return;
        }
    }
    // A point is a gap: point k is between letters k - 1 and k.  The
    // discretionary goes before any kern that follows the left letter:
    // TeX deletes the whole word and reconstitutes it (tex.web:17682), so a
    // kern across the hyphen point -- cmr10's n-t kern, say -- is not set,
    // and at a break the kern is pruned from the start of the next line.
    let mut inserted: Option<u8> = None;
    for (k, node) in nodes.iter().enumerate() {
        let at = starts[k] as u8;
        if k > 0 && points.contains(&at) && inserted != Some(at) {
            out.push(Node::disc(vec![hyphen.clone()], Vec::new(), Vec::new()));
            inserted = Some(at);
        }
        out.push(node.clone());
    }
}

/// A cut of a word: the characters one run of the lig/kern program
/// translates without stopping, and the nodes it produced.
#[cfg(feature = "hyphen")]
struct Cut {
    start: usize,
    end: usize,
    major: Vec<Piece>,
}

/// Rebuild a word around its hyphen points the way TeX's `reconstitute`
/// does (tex.web:17787): a discretionary replaces the cut it sits in, so
/// the unbroken word keeps the ligatures and kerns that cross the point.
///
/// A point at the end of a cut whose last node is not a kern lies after the
/// cut (`pre` is the hyphen alone); every other point lies before the cut's
/// nodes, with `pre` the cut's characters up to the point and a hyphen, and
/// `post` the characters after the point, set again.
#[cfg(feature = "hyphen")]
fn reconstituted(
    tfm: &Tfm,
    font: u16,
    chars: &[u32],
    points: &[u8],
    hyphen: &Node,
) -> Option<Vec<Node>> {
    let Node::Glyph(glyph) = hyphen else {
        return None;
    };
    let hchar = glyph.ch;
    // The ligature program records components in a byte.
    if hchar > u32::from(u8::MAX) {
        return None;
    }
    let major = set_word(tfm, chars, false);
    let mut cuts: Vec<Cut> = Vec::new();
    let mut at = 0usize;
    for piece in major {
        match &piece {
            Piece::Glyph { .. } | Piece::Missing(_) => {
                cuts.push(Cut {
                    start: at,
                    end: at,
                    major: vec![piece],
                });
                at += 1;
            }
            Piece::Ligature { components, .. } => {
                let width = components.len().max(1);
                cuts.push(Cut {
                    start: at,
                    end: at + width - 1,
                    major: vec![piece],
                });
                at += width;
            }
            // The kern ends the cut of the character before it.
            Piece::Kern(_) => cuts.last_mut()?.major.push(piece),
        }
    }
    if at != chars.len() {
        return None;
    }
    // A break after letter p - 1 belongs to the cut that contains it.
    let mut breaks: Vec<Vec<usize>> = vec![Vec::new(); cuts.len()];
    for &point in points {
        let after = usize::from(point).checked_sub(1)?;
        let cut = cuts
            .iter()
            .position(|cut| cut.start <= after && after <= cut.end)?;
        breaks[cut].push(after);
    }
    let mut out = Vec::new();
    for (cut, at) in cuts.iter().zip(&breaks) {
        let Some(&first) = at.first() else {
            out.extend(pieces(cut.major.clone(), font));
            continue;
        };
        // A second hyphen strictly inside the same cut would need TeX's
        // chained post-break lists; leave that to the fallback.  A second
        // hyphen at the cut's end is an ordinary hyphen after the cut.
        if at[1..].iter().any(|&after| after < cut.end) {
            return None;
        }
        let before = first < cut.end || matches!(cut.major.last(), Some(Piece::Kern(_)));
        if before {
            let mut left = chars[cut.start..=first].to_vec();
            left.push(hchar);
            let pre = pieces(set_word(tfm, &left, false), font);
            let post = pieces(set_word(tfm, &chars[first + 1..=cut.end], false), font);
            out.push(Node::disc(pre, post, pieces(cut.major.clone(), font)));
        } else {
            out.extend(pieces(cut.major.clone(), font));
        }
        for &after in &at[usize::from(before)..] {
            let _ = after;
            out.push(Node::disc(vec![hyphen.clone()], Vec::new(), Vec::new()));
        }
    }
    Some(out)
}

/// Set a native word again around its hyphens (xetex.web:21590).
///
/// A native word is one node, so the break has to split the character run
/// and set both halves through the shaper.  Only a run that is a single Word
/// can be handled this way; anything else is left as it was.
#[cfg(feature = "hyphen")]
fn reset_native(
    nodes: &[Node],
    chars: &[u32],
    points: &[u8],
    h: &Hyphenator,
    hyphen: &Node,
) -> Option<Vec<Node>> {
    let [Node::Word(word)] = nodes else {
        return None;
    };
    let reshape = h.reshape?;
    if word.chars != chars {
        return None;
    }
    let font = word.font;
    let mut out = Vec::new();
    let mut from = 0usize;
    for &p in points {
        let p = usize::from(p);
        if p <= from || p > chars.len() {
            continue;
        }
        out.push(reshape.reshape(font, &chars[from..p])?);
        out.push(Node::disc(vec![hyphen.clone()], Vec::new(), Vec::new()));
        from = p;
    }
    out.push(reshape.reshape(font, &chars[from..])?);
    Some(out)
}

/// Set a word again around its hyphens (tex.web:17622).
///
/// The pieces between two hyphens are set by the same ligature program that
/// set the word, so "difficult" becomes dif-ficult and not dif-fi-cult.
#[cfg(feature = "hyphen")]
fn reset_word(
    nodes: &[Node],
    chars: &[u32],
    points: &[u8],
    h: &Hyphenator,
    hyphen: &Node,
) -> Option<Vec<Node>> {
    let metrics = h.metrics?;
    let font = match nodes.first()? {
        Node::Glyph(g) => g.font,
        Node::Ligature(l) => l.font,
        _ => return None,
    };
    // TeX hyphenates a word only while it stays in one font (tex.web:17574).
    for node in nodes {
        let same = match node {
            Node::Glyph(g) => g.font == font,
            Node::Ligature(l) => l.font == font,
            _ => false,
        };
        if !same {
            return None;
        }
    }
    let tfm = metrics.tfm(font)?;
    // The word began at the left boundary when its first node says so.
    let boundary = matches!(nodes.first(), Some(Node::Ligature(l)) if l.boundaries & 2 != 0);

    let mut out = Vec::new();
    let mut from = 0usize;
    for &p in points {
        let p = usize::from(p);
        if p <= from || p > chars.len() {
            continue;
        }
        out.extend(pieces(
            set_word(tfm, &chars[from..p], boundary && from == 0),
            font,
        ));
        out.push(Node::disc(vec![hyphen.clone()], Vec::new(), Vec::new()));
        from = p;
    }
    out.extend(pieces(
        set_word(tfm, &chars[from..], boundary && from == 0),
        font,
    ));
    Some(out)
}

/// The nodes a word-setting result becomes.
#[cfg(feature = "hyphen")]
fn pieces(pieces: Vec<Piece>, font: u16) -> Vec<Node> {
    pieces
        .into_iter()
        .filter_map(|piece| match piece {
            Piece::Glyph { ch, info } => Some(Node::glyph(
                font,
                ch,
                Dimensions::new(info.width, info.height, info.depth),
            )),
            Piece::Ligature {
                ch,
                info,
                components,
                boundaries,
            } => Some(Node::ligature(
                font,
                ch,
                Dimensions::new(info.width, info.height, info.depth),
                components,
                boundaries,
            )),
            Piece::Kern(width) => Some(Node::kern(width)),
            // The interpreter has already reported a missing character.
            Piece::Missing(_) => None,
        })
        .collect()
}

/// An open entry of e-TeX's LR stack, as the line breaker keeps it: the end
/// directive that closes it (etex.ch:3890-3914).  A formula boundary
/// (`\mathon`) is the stack's M entry; the direction directives are L and R.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum LrOpen {
    Math,
    Left,
    Right,
}

impl LrOpen {
    /// The begin directive that opens this entry.
    fn kind(self) -> DirKind {
        match self {
            Self::Math => DirKind::BeginM,
            Self::Left => DirKind::BeginL,
            Self::Right => DirKind::BeginR,
        }
    }

    /// The entry a begin directive opens, if it is one.
    fn from_kind(kind: DirKind) -> Option<Self> {
        match kind {
            DirKind::BeginM => Some(Self::Math),
            DirKind::BeginL => Some(Self::Left),
            DirKind::BeginR => Some(Self::Right),
            _ => None,
        }
    }

    fn begin(self) -> Node {
        Node::Dir(match self {
            Self::Math => DirKind::BeginM,
            Self::Left => DirKind::BeginL,
            Self::Right => DirKind::BeginR,
        })
    }

    fn end(self) -> Node {
        Node::Dir(match self {
            Self::Math => DirKind::EndM,
            Self::Left => DirKind::EndL,
            Self::Right => DirKind::EndR,
        })
    }
}

/// `@<Adjust the LR stack@>` for one node of a line (etex.ch:3932-3938):
/// a begin (or `\mathon`) pushes, a matching end (or `\mathoff`) pops, and
/// an end that matches nothing leaves the stack as it was.
fn adjust_lr(stack: &mut Vec<LrOpen>, node: &Node) {
    let pop = match node {
        Node::Math(m) => !m.before,
        Node::Dir(DirKind::EndL | DirKind::EndR | DirKind::EndM) => true,
        _ => false,
    };
    if pop {
        let want = match node {
            Node::Math(_) => Some(LrOpen::Math),
            Node::Dir(DirKind::EndL) => Some(LrOpen::Left),
            Node::Dir(DirKind::EndR) => Some(LrOpen::Right),
            Node::Dir(DirKind::EndM) => Some(LrOpen::Math),
            _ => None,
        };
        if want.is_some() && stack.last() == want.as_ref() {
            stack.pop();
        }
        return;
    }
    match node {
        Node::Math(m) if m.before => stack.push(LrOpen::Math),
        Node::Dir(DirKind::BeginL) => stack.push(LrOpen::Left),
        Node::Dir(DirKind::BeginR) => stack.push(LrOpen::Right),
        Node::Dir(DirKind::BeginM) => stack.push(LrOpen::Math),
        _ => {}
    }
}

/// "post_line_break" (tex.web:17260): cut the list at the chosen breaks.
fn build_lines(
    list: &[Node],
    path: &[usize],
    params: &Params,
    initial: &[LrOpen],
) -> (Vec<Line>, Vec<LrOpen>) {
    let mut lines = Vec::new();
    let mut from = None;
    // e-TeX carries the LR stack from one line to the next, so a formula or
    // a direction run that spans a break is closed at the end of one line
    // and opened again at the start of the next (etex.ch:3838-3845).
    let mut lr: Vec<LrOpen> = initial.to_vec();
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
        // A break taken at a penalty keeps the penalty node, which sits
        // before the rightskip glue in the packed line.  A glue break drops
        // the glue, and a discretionary replaces itself.  A break at a kern
        // or a maths boundary keeps the node with its width zeroed
        // (tex.web:17353: `width(q):=0`).
        match list.get(end) {
            Some(node @ Node::Penalty(_)) => nodes.push(node.clone()),
            Some(Node::Kern(_)) => nodes.push(Node::kern(0)),
            Some(Node::Math(m)) => nodes.push(Node::Math(MathNode { width: 0, ..*m })),
            _ => {}
        }
        // \rightskip takes the place of the glue the break removed, and
        // \leftskip opens every line, the first one too: \parindent is what
        // only the first line gets (tex.web:17380, 17408).
        nodes.push(Node::glue(params.right_skip));
        // TeX compares the specification with zero_glue, and scan_glue hands
        // back zero_glue for anything whose three dimensions are zero, so a
        // zero \leftskip adds no node however it was written (tex.web:8529).
        let left = params.left_skip;
        let has_left = left.width != 0 || left.stretch != 0 || left.shrink != 0;
        if has_left {
            nodes.insert(0, Node::glue(left));
        }
        if params.text_direction {
            // The markers the stack held when the line began open it:
            // innermost last, outermost first.  Scanning the line's own
            // nodes then updates the stack, and what is still open is closed
            // before \rightskip for the next line to reopen.
            let open_before = lr.clone();
            for node in &nodes {
                adjust_lr(&mut lr, node);
            }
            let begins: Vec<Node> = open_before.iter().map(|open| open.begin()).collect();
            let at = usize::from(has_left);
            nodes.splice(at..at, begins);
            let ends: Vec<Node> = lr.iter().rev().map(|open| open.end()).collect();
            let before_rightskip = nodes.len().saturating_sub(1);
            nodes.splice(before_rightskip..before_rightskip, ends);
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
    (lines, lr)
}
