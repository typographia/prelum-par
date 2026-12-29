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

use prelum_box::{
    badness, is_explicit_kern, is_margin_kern_tag, kern_tag_at, print_scaled, DirKind,
    Discretionary, Glue, MathNode, Node, Order, Scaled, KERN_TAG_ACCENT, KERN_TAG_EXPLICIT,
    KERN_TAG_FONT, KERN_TAG_LEFT_MARGIN, KERN_TAG_RIGHT_MARGIN,
};
#[cfg(feature = "hyphen")]
use prelum_box::{is_kern_tag, is_normal_kern};
#[cfg(feature = "hyphen")]
use prelum_box::Dimensions;
#[cfg(feature = "hyphen")]
use prelum_font_tfm::{set_word, Piece, Tfm};
#[cfg(feature = "hyphen")]
use prelum_hyphen::Hyphenation;

mod parallel;
pub use parallel::{
    layout_paragraph, layout_paragraphs, layout_paragraphs_parallel, ParHyphenator, ParJob,
    ParResult,
};

pub mod memo;
pub use memo::{par_job_digest, ParMemo};
pub use prelum_input::MemoStats;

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

/// Which margin a protrusion kern sits at.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MarginSide {
    /// The left margin (`left_side` in pdftex.web).
    Left,
    /// The right margin (`right_side` in pdftex.web).
    Right,
}

/// pdfTeX's character protrusion widths (`pdftex.web:20866`, `char_pw`).
///
/// The paragraph breaker asks for the width of the first and last protrusible
/// character of a candidate line, in scaled points, when
/// [`Protrusion::affects_line_breaking`] is true (pdfTeX `\pdfprotrudechars`
/// greater than one).  The same widths become negative `margin_kern_node`
/// kerns at the left and right edges of each finished line for every positive
/// level.
pub trait Protrusion {
    /// `left_pw`: how far `node` protrudes into the left margin, positive to
    /// the right.  Non-character nodes answer zero.
    fn left_width(&self, node: &Node) -> i32;
    /// `right_pw`: how far `node` protrudes into the right margin.
    fn right_width(&self, node: &Node) -> i32;
    /// Whether protrusion also changes line breaking (`\pdfprotrudechars>1`).
    /// Level one inserts the kerns but leaves `line_break` untouched.
    fn affects_line_breaking(&self) -> bool {
        true
    }
}

/// The margin protrusion kern starting at `list[index]`: a reserved tag
/// immediately followed by the kern carrying the width.
#[must_use]
pub fn margin_kern_at(list: &[Node], index: usize) -> Option<(MarginSide, i32)> {
    let side = match list.get(index) {
        Some(Node::Tag(KERN_TAG_LEFT_MARGIN)) => MarginSide::Left,
        Some(Node::Tag(KERN_TAG_RIGHT_MARGIN)) => MarginSide::Right,
        _ => return None,
    };
    match list.get(index + 1) {
        Some(Node::Kern(width)) => Some((side, *width)),
        _ => None,
    }
}

/// The margin protrusion kern whose kern node is at `list[index]`.
#[must_use]
pub fn margin_kern_ending_at(list: &[Node], index: usize) -> Option<(MarginSide, i32)> {
    let Some(Node::Kern(width)) = list.get(index) else {
        return None;
    };
    let side = match index.checked_sub(1).and_then(|i| list.get(i)) {
        Some(Node::Tag(KERN_TAG_LEFT_MARGIN)) => MarginSide::Left,
        Some(Node::Tag(KERN_TAG_RIGHT_MARGIN)) => MarginSide::Right,
        _ => return None,
    };
    Some((side, *width))
}

/// Whether a node is skipable at a margin during character protrusion
/// (`cp_skipable`, pdftex.web:24548).  A preceding explicit/accent/margin tag
/// keeps a kern from counting as a normal (skipable) kern.
#[must_use]
pub fn protrusion_skipable(list: &[Node], index: usize) -> bool {
    let Some(node) = list.get(index) else {
        return true;
    };
    match node {
        Node::Ins(_)
        | Node::Mark(_)
        | Node::Adjust(_)
        | Node::Penalty(_)
        | Node::Special(_)
        | Node::Write(_)
        | Node::SavePos => true,
        Node::Tag(tag) => !is_margin_kern_tag(*tag),
        Node::Discretionary(d) => d.pre.is_empty() && d.post.is_empty() && d.replace.is_empty(),
        Node::Math(m) => m.width == 0,
        Node::Dir(_) => true,
        Node::Leaders(l) => glue_is_zero(&l.glue),
        Node::Kern(width) => {
            if *width == 0 {
                return true;
            }
            let tagged = index.checked_sub(1).and_then(|i| match list.get(i) {
                Some(Node::Tag(tag)) => Some(*tag),
                _ => None,
            });
            !matches!(
                tagged,
                Some(
                    KERN_TAG_EXPLICIT
                        | KERN_TAG_ACCENT
                        | KERN_TAG_LEFT_MARGIN
                        | KERN_TAG_RIGHT_MARGIN
                )
            )
        }
        Node::Glue(glue) => glue_is_zero(glue),
        Node::HList(hlist) => {
            hlist.dims.width == 0
                && hlist.dims.height == 0
                && hlist.dims.depth == 0
                && hlist.list.is_empty()
        }
        _ => false,
    }
}

fn glue_is_zero(glue: &Glue) -> bool {
    glue.width == 0
        && glue.stretch == 0
        && glue.shrink == 0
        && glue.stretch_order == Order::Normal
        && glue.shrink_order == Order::Normal
}

/// Remove pdfTeX's top-level margin kerns, as `unpackage` does when a box is
/// unboxed (`pdftex.web:30181`).  Nested boxes keep theirs.
#[must_use]
pub fn strip_margin_kerns(list: Vec<Node>) -> Vec<Node> {
    let mut out = Vec::with_capacity(list.len());
    let mut iter = list.into_iter().peekable();
    while let Some(node) = iter.next() {
        if let Node::Tag(tag) = node {
            if is_margin_kern_tag(tag) && matches!(iter.peek(), Some(Node::Kern(_))) {
                let _ = iter.next();
                continue;
            }
        }
        out.push(node);
    }
    out
}

fn find_left_skipable(
    nodes: &[Node],
    mut index: usize,
    protrusion: &dyn Protrusion,
) -> Option<i32> {
    while index < nodes.len() {
        if let Node::HList(hlist) = &nodes[index] {
            if !hlist.list.is_empty() {
                if let Some(width) = find_left_skipable(&hlist.list, 0, protrusion) {
                    return Some(width);
                }
                index += 1;
                continue;
            }
        }
        if margin_kern_at(nodes, index).is_some() {
            return Some(0);
        }
        if protrusion_skipable(nodes, index) {
            index += 1;
            continue;
        }
        return Some(protrusion.left_width(&nodes[index]));
    }
    None
}

fn find_right_skipable(
    nodes: &[Node],
    index: usize,
    lower: usize,
    protrusion: &dyn Protrusion,
) -> Option<i32> {
    if index < lower {
        return None;
    }
    if let Node::HList(hlist) = &nodes[index] {
        if !hlist.list.is_empty() {
            if let Some(width) =
                find_right_skipable(&hlist.list, hlist.list.len() - 1, 0, protrusion)
            {
                return Some(width);
            }
            if index == lower {
                return None;
            }
            return find_right_skipable(nodes, index - 1, lower, protrusion);
        }
    }
    if margin_kern_ending_at(nodes, index).is_some() {
        return Some(0);
    }
    if protrusion_skipable(nodes, index) {
        if index == lower {
            return None;
        }
        return find_right_skipable(nodes, index - 1, lower, protrusion);
    }
    Some(protrusion.right_width(&nodes[index]))
}

fn find_left_total(list: &[Node], mut index: usize, protrusion: &dyn Protrusion) -> i32 {
    while index < list.len() && discardable_at(list, index) {
        index += 1;
    }
    find_left_skipable(list, index, protrusion).unwrap_or(0)
}

/// pdfTeX's `total_pw(q, p)` (pdftex.web:24654): the protrusion of a
/// candidate line from break `from` to break `to`, added to the line's
/// shortfall when `\pdfprotrudechars > 1`.
fn total_pw(
    list: &[Node],
    from: Option<usize>,
    to: usize,
    protrusion: &dyn Protrusion,
) -> i32 {
    let n = list.len();
    let content_start = line_start(list, from);
    let right = if to >= n {
        if n == 0 || content_start >= n {
            0
        } else {
            find_right_skipable(list, n - 1, content_start, protrusion).unwrap_or(0)
        }
    } else if let Some(Node::Discretionary(d)) = list.get(to) {
        if let Some(last) = d.pre.last() {
            protrusion.right_width(last)
        } else if to == 0 || content_start >= to {
            0
        } else {
            find_right_skipable(list, to - 1, content_start, protrusion).unwrap_or(0)
        }
    } else if to == 0 || content_start >= to {
        0
    } else {
        find_right_skipable(list, to - 1, content_start, protrusion).unwrap_or(0)
    };
    let left = if let Some(at) = from {
        match list.get(at) {
            Some(Node::Discretionary(d)) => {
                if let Some(first) = d.post.first() {
                    protrusion.left_width(first)
                } else {
                    find_left_total(list, at + 1, protrusion)
                }
            }
            _ => find_left_total(list, at, protrusion),
        }
    } else {
        find_left_total(list, 0, protrusion)
    };
    left + right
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
    /// Use the per-language hyphenation data LuaTeX attaches to the table:
    /// pre/post hyphen characters, `\hyphenationmin` and `\hjcode`.
    pub use_lua_hyphen_data: bool,
    /// Where the metrics come from, when a word may be re-set.  Without it a
    /// break is only ever put between two nodes, never inside a ligature.
    pub metrics: Option<&'a dyn FontMetrics>,
    /// Where a native word is re-set after a break inside it.
    pub reshape: Option<&'a dyn Reshape>,
}

/// The marker a TeX `language_node` leaves in a paragraph list: an e-TeX
/// language whatsit (`fix_language`, tex.web:24945).  It is carried as a
/// reserved [`Node::Tag`] so the shared box crate needs no new node type.
#[must_use]
pub fn language_tag(language: u8, left: u8, right: u8) -> u32 {
    0x4c00_0000
        | (u32::from(language) << 16)
        | (u32::from(left & 0x3f) << 10)
        | (u32::from(right & 0x3f) << 4)
}

#[cfg(feature = "hyphen")]
fn decode_language_tag(tag: u32) -> Option<(u8, u8, u8)> {
    if tag & 0xff00_0000 != 0x4c00_0000 {
        return None;
    }
    Some((
        ((tag >> 16) & 0xff) as u8,
        ((tag >> 10) & 0x3f) as u8,
        ((tag >> 4) & 0x3f) as u8,
    ))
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
#[derive(Clone, Debug, PartialEq, Eq)]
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
        // TeX stores leaders as a glue node (tex.web:21902): its width,
        // stretch and shrink are the line-breaking totals, not just its
        // width.  A fill leader is infinite stretch that makes the first
        // pass feasible.
        Node::Leaders(l) => glue_sums(&l.glue),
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

/// Whether the node at `index` is discarded at the start of a line after a
/// break (tex.web:17290: glue, explicit kerns, maths boundaries, penalties).
/// A leaders node is a glue node in TeX, so it goes with them.  A normal or
/// accent kern is kept, and its subtype tag stays with it; generic marker
/// tags are still transparent like the glue they sit in.
fn discardable_at(list: &[Node], index: usize) -> bool {
    match &list[index] {
        Node::Glue(_) | Node::Leaders(_) | Node::Penalty(_) | Node::Math(_) => true,
        Node::Kern(_) => matches!(
            kern_tag_at(list, index),
            Some(KERN_TAG_EXPLICIT | KERN_TAG_LEFT_MARGIN | KERN_TAG_RIGHT_MARGIN)
        ),
        // The accent tag starts the kept accent-kern pair, so pruning stops
        // there; an explicit or margin tag is pruned with its kern.
        Node::Tag(tag) => *tag != KERN_TAG_ACCENT,
        _ => false,
    }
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

fn breaks_of(list: &[Node], params: &Params, breaks: &mut Vec<Breakpoint>) {
    breaks.clear();
    // `auto_breaking` starts out true, is turned off by `\mathon` and on
    // again by `\mathoff` (tex.web:17084): no glue inside an inline formula
    // is a legal breakpoint.
    let mut auto_breaking = true;
    let mut previous_non_tag: Option<usize> = None;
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
            Node::Dir(DirKind::BeginL | DirKind::EndL | DirKind::BeginR | DirKind::EndR) => {
                // e-TeX's `kern_break` for a direction math node: a glue
                // right after it is reached by breaking at the node itself
                // (etex.ch:1919).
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
                // glue, an explicit kern, a penalty or a formula's boundary.
                // A normal or accent kern is a legal predecessor, and a
                // host's tag is transparent here: the glue behaves as if the
                // tag were not in the list.
                let legal = previous_non_tag.is_some_and(|p| {
                    precedes_break(&list[p])
                        || (matches!(list[p], Node::Kern(_)) && !is_explicit_kern(list, p))
                });
                // The paragraph's leading glue is not a breakpoint: TeX's
                // `prev_p` points at the glue itself there, and a glue does
                // not precede a break (tex.web:17075, 3108).
                if auto_breaking && legal {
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
                    let forced = *p <= EJECT_PENALTY;
                    breaks.push(Breakpoint {
                        at: i,
                        penalty: if forced { EJECT_PENALTY } else { *p },
                        flagged: false,
                        forced,
                    });
                }
            }
            Node::Kern(_) => {
                // `kern_break`: an explicit kern before glue is a breakpoint,
                // but not inside a formula (tex.web:17061); a normal kern
                // reaches the following glue breakpoint instead.
                if auto_breaking && is_explicit_kern(list, i) && glue_follows(list, i) {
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
            // otherwise (tex.web:17130).  `try_break` first clamps the
            // penalty into range: `abs(pi)>=inf_penalty` inhibits a positive
            // penalty outright and turns a negative one into a forced break
            // (tex.web:16406).  A discretionary already in the list (such as
            // the empty one TeX puts after an explicit hyphen, tex.web:20182)
            // is a legal break in every pass; only automatic hyphenation is
            // confined to the second pass.
            Node::Discretionary(d) => {
                let penalty = d.penalty.unwrap_or(if d.pre.is_empty() {
                    params.ex_hyphen_penalty
                } else {
                    params.hyphen_penalty
                });
                if penalty < INF_PENALTY {
                    let forced = penalty <= EJECT_PENALTY;
                    breaks.push(Breakpoint {
                        at: i,
                        penalty: if forced { EJECT_PENALTY } else { penalty },
                        flagged: true,
                        forced,
                    });
                }
            }
            _ => {}
        }
        if !matches!(node, Node::Tag(_)) {
            previous_non_tag = Some(i);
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

/// One active node, and the passive path that reaches it.
#[derive(Clone, Copy, Debug)]
struct State {
    demerits: i64,
    /// The index in "states" of the line before this one; None is the start.
    prev: Option<usize>,
    /// The fitness class of the line that ended at this breakpoint.
    fit: usize,
    /// The breakpoint ended at a discretionary.
    flagged: bool,
    /// The line number that starts after this breakpoint.  TeX keeps it on
    /// the active node (tex.web:16704); `\parshape` and `\hangindent` read it
    /// to decide how wide the next line is, and `\looseness` selects by it.
    line: i32,
    /// 0 for the start of the paragraph, otherwise one more than the index
    /// in "breaks" of the breakpoint this state ends at.
    origin: usize,
    /// e-TeX's `active_short`: the shortfall of the line that ended here
    /// (etex.ch:6094).  Only `\lastlinefit` reads it.
    short: i64,
    /// e-TeX's `active_glue`: the stretch or shrink of that line.
    glue: i64,
}

/// The best feasible break at the current position for one source
/// line-number class, per fitness class (tex.web:16426).
struct PendingBreaks {
    minimal: [i64; 4],
    minimum: i64,
    place: [usize; 4],
    line: [i32; 4],
    short: [i64; 4],
    glue: [i64; 4],
}

impl PendingBreaks {
    fn new() -> Self {
        Self {
            minimal: [AWFUL_BAD; 4],
            minimum: AWFUL_BAD,
            place: [0; 4],
            line: [0; 4],
            short: [0; 4],
            glue: [0; 4],
        }
    }
}

/// `short_display` (tex.web:3541): highlights of a node list, as the
/// `\tracingparagraphs` trace prints the material between breakpoints.
fn short_display(list: &[Node], out: &mut String) {
    for node in list {
        match node {
            Node::HList(_)
            | Node::VList(_)
            | Node::Ins(_)
            | Node::Mark(_)
            | Node::Adjust(_)
            | Node::Special(_)
            | Node::Write(_)
            | Node::SavePos
            | Node::Tag(_) => out.push_str("[]"),
            Node::Rule(_) => out.push('|'),
            Node::Glue(g) => {
                if g.width != 0 || g.stretch != 0 || g.shrink != 0 {
                    out.push(' ');
                }
            }
            Node::Leaders(l) => {
                if l.glue.width != 0 || l.glue.stretch != 0 || l.glue.shrink != 0 {
                    out.push(' ');
                }
            }
            Node::Math(_) | Node::Dir(_) => out.push('$'),
            Node::Ligature(l) => {
                for &c in &l.components {
                    out.push(char::from(c));
                }
            }
            Node::Word(w) => {
                for &c in &w.chars {
                    if let Some(ch) = char::from_u32(c) {
                        out.push(ch);
                    }
                }
            }
            Node::Discretionary(d) => {
                short_display(&d.pre, out);
                short_display(&d.post, out);
            }
            Node::Glyph(_) | Node::Kern(_) | Node::Penalty(_) => {}
        }
    }
}

/// `@<Create new active nodes for the best feasible breaks just found@>`
/// (tex.web:16472): turn the pending winners of a line-number class into
/// active nodes at the current breakpoint, inserted before `insert_at`.
#[allow(clippy::too_many_arguments)]
fn create_active_nodes(
    pending: &mut PendingBreaks,
    states: &mut Vec<State>,
    active: &mut Vec<usize>,
    insert_at: usize,
    origin: usize,
    flagged: bool,
    adj_demerits: i64,
    do_last_line_fit: bool,
    is_final: bool,
    trace: &mut Option<&mut String>,
) -> usize {
    let limit = if adj_demerits >= AWFUL_BAD - pending.minimum {
        AWFUL_BAD - 1
    } else {
        pending.minimum + adj_demerits
    };
    let mut inserted = 0;
    for fit in 0..4 {
        if pending.minimal[fit] <= limit {
            let id = states.len();
            let total = pending.minimal[fit];
            let line_no = pending.line[fit];
            let prev = pending.place[fit];
            let short = pending.short[fit];
            let glue = pending.glue[fit];
            states.push(State {
                demerits: total,
                prev: Some(prev),
                fit,
                flagged,
                line: line_no + 1,
                origin,
                short: if do_last_line_fit { short } else { 0 },
                glue: if do_last_line_fit { glue } else { 0 },
            });
            if let Some(out) = trace.as_deref_mut() {
                use std::fmt::Write;
                let _ = write!(out, "@@{id}: line {line_no}.{fit}");
                if flagged {
                    out.push('-');
                }
                let _ = write!(out, " t={total}");
                if do_last_line_fit {
                    let short_scaled = short.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as Scaled;
                    let glue_scaled = glue.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as Scaled;
                    let _ = write!(out, " s={}", print_scaled(short_scaled));
                    out.push_str(if is_final { " a=" } else { " g=" });
                    let _ = write!(out, "{}", print_scaled(glue_scaled));
                }
                let _ = writeln!(out, " -> @@{prev}");
            }
            active.insert(insert_at + inserted, id);
            inserted += 1;
        }
        pending.minimal[fit] = AWFUL_BAD;
    }
    pending.minimum = AWFUL_BAD;
    inserted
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
/// before it turned into an infinite penalty (tex.web:16078).  Consumes the
/// caller's list so the sentinel is added without cloning it.
fn with_parfillskip_owned(mut paragraph: Vec<Node>, fillskip: Glue) -> Vec<Node> {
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
    while i < list.len() && discardable_at(list, i) {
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

/// Scratch storage reused by the passes of one paragraph.
#[derive(Default)]
struct PassScratch {
    breaks: Vec<Breakpoint>,
    prefix: Vec<Sums>,
    pre_sums: Vec<Sums>,
    post_sums: Vec<Sums>,
    states: Vec<State>,
    active: Vec<usize>,
    path: Vec<usize>,
}

/// One pass's chosen path's last-line adjustment.
struct PassResult {
    /// `active_short` of the chosen last active node.
    short: i64,
    /// `active_glue` of the chosen last active node.
    glue: i64,
    /// How many lines the chosen path differs from the fewest-demerits path
    /// (tex.web:17222); zero when `\looseness` is zero.
    looseness: i32,
}

#[allow(clippy::too_many_arguments)]
fn run_pass(
    list: &[Node],
    params: &Params,
    shape: Shape<'_>,
    threshold: i32,
    final_pass: bool,
    extra_stretch: i64,
    looseness: i32,
    start_line: i32,
    protrusion: Option<&dyn Protrusion>,
    scratch: &mut PassScratch,
    mut trace: Option<&mut String>,
) -> Option<PassResult> {
    let PassScratch {
        breaks,
        prefix,
        pre_sums,
        post_sums,
        states,
        active,
        path,
    } = scratch;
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
    breaks_of(list, params, breaks);
    let n = list.len();

    // Prefix sums over the list, with a discretionary counted as its
    // replacement text.
    prefix.clear();
    prefix.reserve_exact(n + 1);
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
    pre_sums.clear();
    post_sums.clear();
    pre_sums.reserve_exact(breaks.len());
    post_sums.reserve_exact(breaks.len());
    for brk in breaks.iter() {
        pre_sums.push(disc_sums(brk.at, true));
        post_sums.push(disc_sums(brk.at, false));
    }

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

    // TeX's `last_special_line` and `easy_line` (tex.web:16695, 16717):
    // line widths beyond `last_special_line` are all the same, so with
    // `\looseness` zero their line numbers are one equivalence class.  With
    // a non-zero looseness every line number is its own class, so the
    // search keeps the best path for each distinct line count.
    let last_special_line = if !shape.lines.is_empty() {
        i32::try_from(shape.lines.len())
            .unwrap_or(i32::MAX)
            .saturating_sub(1)
    } else if shape.hang_indent == 0 {
        0
    } else {
        shape.hang_after.saturating_abs()
    };
    const MAX_LINE_NUMBER: i32 = i32::MAX;
    let easy_line = if looseness == 0 {
        last_special_line
    } else {
        MAX_LINE_NUMBER
    };

    // State 0 is the start of the paragraph.  Every other state is an
    // active node TeX would put on its active list; `active` holds their ids
    // in TeX's line-number order (tex.web:16260, 16412).
    states.clear();
    states.reserve(breaks.len().saturating_mul(4).saturating_add(1));
    states.push(State {
        demerits: 0,
        prev: None,
        fit: DECENT,
        // The breakpoint standing for the beginning of the paragraph is
        // `unhyphenated` (tex.web:17032), so a hyphen at the end of the
        // first line pays no double-hyphen demerits.
        flagged: false,
        line: start_line,
        origin: 0,
        short: 0,
        glue: 0,
    });
    active.clear();
    active.push(0);
    path.clear();
    let mut printed_start = 0usize;

    let adj_demerits = i64::from(params.adj_demerits).abs();
    for (j, brk) in breaks.iter().enumerate() {
        let brk = *brk;
        let mut pending = PendingBreaks::new();
        let mut printed_this_break = false;
        let mut old_l: i32 = 0;
        let mut i = 0usize;
        while i < active.len() {
            let r_id = active[i];
            let l = states[r_id].line;
            if l > old_l {
                // A line-number class has ended: create new active nodes
                // for the best feasible breaks found in it (tex.web:16472).
                // When `old_l = easy_line` and the next real active node has
                // a larger number, TeX merges the last special class into
                // the equivalent class beyond it; only the sentinel flushes.
                if pending.minimum < AWFUL_BAD && old_l != easy_line {
                    let inserted = create_active_nodes(
                        &mut pending,
                        states,
                        active,
                        i,
                        j + 1,
                        brk.flagged,
                        adj_demerits,
                        do_last_line_fit,
                        brk.at == n,
                        &mut trace,
                    );
                    i += inserted;
                }
                if l > easy_line {
                    old_l = MAX_LINE_NUMBER - 1;
                } else {
                    old_l = l;
                }
            }

            let source = states[r_id];
            let from = if source.origin == 0 {
                None
            } else {
                Some(breaks[source.origin - 1].at)
            };
            let post = if source.origin == 0 {
                Sums::default()
            } else {
                post_sums[source.origin - 1]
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
            // line number (tex.web:16743).  Each active node carries the
            // number of the line it starts, so a state with another line
            // count uses its own width instead of being collapsed into one.
            let (_, width) = shape.at(l, params.width);
            let shortfall = i64::from(width) - seg.width;
            let shortfall = match protrusion {
                Some(protrusion) if protrusion.affects_line_breaking() => {
                    shortfall + i64::from(total_pw(list, from, brk.at, protrusion))
                }
                _ => shortfall,
            };
            let (base_b, base_fit) = badness_and_fit(shortfall, &seg);

            // e-TeX's last-line algorithm, in TeX's own order: the
            // special computation for the final line first, then the
            // ordinary badness, and the adjustment values stored beside
            // the fitness (etex.ch:6141, 6162, 6188).
            let (b, fit, short, glue) = if !do_last_line_fit {
                (base_b, base_fit, 0, 0)
            } else if brk.at == n {
                if shortfall > 0 && seg.infinite() {
                    match last_line_adjustment(
                        source.short,
                        source.glue,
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

            // An overfull line, or a forced break, ends the life of the
            // active node it started from: later lines from there can only be
            // worse (tex.web:16769).  In the final pass one survivor is kept
            // as the artificial-demerit break so the pass can finish.
            let mut record = true;
            let mut artificial = false;
            let stays_active;
            if b > INF_BAD || brk.forced {
                if final_pass
                    && pending.minimum == AWFUL_BAD
                    && i == 0
                    && active.len() == 1
                {
                    artificial = true;
                    stays_active = false;
                } else if b > threshold {
                    record = false;
                    stays_active = false;
                } else {
                    stays_active = false;
                }
            } else if b > threshold {
                record = false;
                stays_active = true;
            } else {
                stays_active = true;
            }

            if record {
                let d = if artificial {
                    0
                } else {
                    demerits(params, b, fit, source.fit, &brk, brk.at == n, source.flagged)
                };
                if let Some(out) = trace.as_deref_mut() {
                    use std::fmt::Write;
                    if !printed_this_break {
                        let end = if brk.at < n {
                            brk.at + 1
                        } else {
                            n
                        };
                        if printed_start < end {
                            let mut shown = String::new();
                            short_display(&list[printed_start..end], &mut shown);
                            out.push_str(&shown);
                        }
                        out.push('\n');
                        printed_start = end;
                        printed_this_break = true;
                    }
                    out.push('@');
                    match list.get(brk.at) {
                        None => out.push_str("\\par"),
                        Some(Node::Penalty(_)) => out.push_str("\\penalty"),
                        Some(Node::Discretionary(_)) => out.push_str("\\discretionary"),
                        Some(Node::Kern(_)) => out.push_str("\\kern"),
                        Some(Node::Math(_) | Node::Dir(_)) => out.push_str("\\math"),
                        _ => {}
                    }
                    let _ = write!(out, " via @@{r_id} b=");
                    if b > INF_BAD {
                        out.push('*');
                    } else {
                        let _ = write!(out, "{b}");
                    }
                    let _ = write!(out, " p={}", brk.penalty);
                    out.push_str(" d=");
                    if artificial {
                        out.push('*');
                    } else {
                        let _ = write!(out, "{d}");
                    }
                    out.push('\n');
                }
                let total = (source.demerits + d).min(AWFUL_BAD);
                if total <= pending.minimal[fit] {
                    pending.minimal[fit] = total;
                    pending.place[fit] = r_id;
                    pending.line[fit] = l;
                    if do_last_line_fit {
                        pending.short[fit] = short;
                        pending.glue[fit] = glue;
                    }
                    if total < pending.minimum {
                        pending.minimum = total;
                    }
                }
            }

            if stays_active {
                i += 1;
            } else {
                active.remove(i);
            }
        }

        // The sentinel `last_active` has line number max_halfword: it always
        // ends the current class and flushes any breaks found in it.
        if pending.minimum < AWFUL_BAD {
            create_active_nodes(
                &mut pending,
                states,
                active,
                active.len(),
                j + 1,
                brk.flagged,
                adj_demerits,
                do_last_line_fit,
                brk.at == n,
                &mut trace,
            );
        }
        if active.is_empty() {
            // With no breakpoint left to start a line from, the pass is over
            // (tex.web:17000).
            return None;
        }
    }

    if active.is_empty() {
        return None;
    }

    // `@<Find an active node with fewest demerits@>` (tex.web:17210).
    let mut best_id = active[0];
    let mut fewest_demerits = states[best_id].demerits;
    for &id in active.iter().skip(1) {
        let demerits = states[id].demerits;
        if demerits < fewest_demerits {
            fewest_demerits = demerits;
            best_id = id;
        }
    }
    let best_line = states[best_id].line;

    // `@<Find the best active node for the desired looseness@>`
    // (tex.web:17222).  `best_line` stays the fewest-demerits path's line
    // count throughout the scan.
    let (chosen, actual_looseness) = if looseness == 0 {
        (best_id, 0)
    } else {
        let mut actual_looseness = 0;
        let mut chosen = best_id;
        let mut chosen_demerits = fewest_demerits;
        for &id in active.iter() {
            let state = states[id];
            let line_diff = state.line - best_line;
            if ((line_diff < actual_looseness) && (looseness <= line_diff))
                || ((line_diff > actual_looseness) && (looseness >= line_diff))
            {
                chosen = id;
                actual_looseness = line_diff;
                chosen_demerits = state.demerits;
            } else if line_diff == actual_looseness && state.demerits < chosen_demerits {
                chosen = id;
                chosen_demerits = state.demerits;
            }
        }
        (chosen, actual_looseness)
    };

    let chosen_state = states[chosen];
    path.clear();
    let mut cursor = chosen;
    loop {
        let state = states[cursor];
        if state.origin != 0 {
            path.push(breaks[state.origin - 1].at);
        }
        match state.prev {
            Some(prev) => cursor = prev,
            None => break,
        }
    }
    path.reverse();
    Some(PassResult {
        short: chosen_state.short,
        glue: chosen_state.glue,
        looseness: actual_looseness,
    })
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
    break_lines_with_lr_looseness(list, params, shape, hyphenator, &[], 0).0
}

/// [`break_lines`] honoring `\looseness`: the paragraph is set `looseness`
/// lines longer than the fewest-demerits solution when possible
/// (tex.web:17222).
#[must_use]
pub fn break_lines_with_looseness(
    list: &[Node],
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
    looseness: i32,
) -> Vec<Line> {
    break_lines_with_lr_looseness(list, params, shape, hyphenator, &[], looseness).0
}

/// [`break_lines_with_looseness`] starting at paragraph line `start_line`
/// (`\prevgraf + 1`) for a paragraph continued after a display.
#[must_use]
pub fn break_lines_with_looseness_from(
    list: &[Node],
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
    looseness: i32,
    start_line: i32,
) -> Vec<Line> {
    break_lines_with_lr_looseness_from(list, params, shape, hyphenator, &[], looseness, start_line).0
}

/// [`break_lines`] taking ownership of the caller's list, so the paragraph
/// can be broken and moved into its lines without cloning the nodes.
#[must_use]
pub fn break_lines_owned(
    list: Vec<Node>,
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
) -> Vec<Line> {
    break_lines_with_lr_owned_looseness(list, params, shape, hyphenator, &[], 0).0
}

/// [`break_lines_owned`] honoring `\looseness`.
#[must_use]
pub fn break_lines_owned_looseness(
    list: Vec<Node>,
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
    looseness: i32,
) -> Vec<Line> {
    break_lines_with_lr_owned_looseness(list, params, shape, hyphenator, &[], looseness).0
}

/// [`break_lines_owned_looseness`] starting at paragraph line `start_line`.
#[must_use]
pub fn break_lines_owned_looseness_from(
    list: Vec<Node>,
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
    looseness: i32,
    start_line: i32,
) -> Vec<Line> {
    break_lines_with_lr_owned_looseness_from(
        list, params, shape, hyphenator, &[], looseness, start_line,
    )
    .0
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
    break_lines_with_lr_owned_looseness(list.to_vec(), params, shape, hyphenator, initial, 0)
}

/// [`break_lines_with_lr`] honoring `\looseness`.
#[must_use]
pub fn break_lines_with_lr_looseness(
    list: &[Node],
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
    initial: &[DirKind],
    looseness: i32,
) -> (Vec<Line>, Vec<DirKind>) {
    break_lines_with_lr_owned_looseness(list.to_vec(), params, shape, hyphenator, initial, looseness)
}

/// [`break_lines_with_lr_looseness`] starting at paragraph line
/// `start_line` (`\prevgraf + 1`), the way a paragraph resumed after a
/// display continues its `\parshape`/`\hangindent` line numbers.
#[must_use]
pub fn break_lines_with_lr_looseness_from(
    list: &[Node],
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
    initial: &[DirKind],
    looseness: i32,
    start_line: i32,
) -> (Vec<Line>, Vec<DirKind>) {
    break_lines_with_lr_owned_looseness_from(
        list.to_vec(), params, shape, hyphenator, initial, looseness, start_line,
    )
}

/// [`break_lines_with_lr_looseness_from`] carrying character protrusion
/// (`\pdfprotrudechars`): the trait supplies the first/last protrusion
/// widths and, when it also affects line breaking, inserts margin kerns.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn break_lines_with_lr_looseness_from_protrusion(
    list: &[Node],
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
    initial: &[DirKind],
    looseness: i32,
    start_line: i32,
    protrusion: Option<&dyn Protrusion>,
) -> (Vec<Line>, Vec<DirKind>) {
    let (lines, lr, _) = break_lines_with_lr_looseness_from_protrusion_passes(
        list, params, shape, hyphenator, initial, looseness, start_line, protrusion,
    );
    (lines, lr)
}

/// [`break_lines_with_lr_looseness_from_protrusion`], also reporting how
/// many line-breaking passes ran (LuaTeX's missing-character diagnostics
/// are emitted once per pass and once while packing each line).
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn break_lines_with_lr_looseness_from_protrusion_passes(
    list: &[Node],
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
    initial: &[DirKind],
    looseness: i32,
    start_line: i32,
    protrusion: Option<&dyn Protrusion>,
) -> (Vec<Line>, Vec<DirKind>, u8) {
    let start_line = start_line.max(1);
    let plan = break_paragraph_owned_looseness_from_impl(
        list.to_vec(),
        params,
        shape,
        hyphenator,
        looseness,
        start_line,
        None,
        protrusion,
    );
    let BrokenParagraph {
        nodes,
        breaks,
        passes,
        ..
    } = plan;
    let initial: Vec<LrOpen> = initial
        .iter()
        .filter_map(|kind| LrOpen::from_kind(*kind))
        .collect();
    let (lines, lr) =
        build_lines_owned(nodes, &breaks, params, shape, &initial, start_line, protrusion);
    (
        lines,
        lr.iter().map(|open| open.kind()).collect(),
        passes,
    )
}

/// [`break_lines_with_lr_looseness_from`] with the `\\tracingparagraphs`
/// trace of the pass that chose the breaks.
#[must_use]
pub fn break_lines_with_lr_looseness_from_traced(
    list: &[Node],
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
    initial: &[DirKind],
    looseness: i32,
    start_line: i32,
) -> (Vec<Line>, Vec<DirKind>, String) {
    break_lines_with_lr_looseness_from_traced_protrusion(
        list, params, shape, hyphenator, initial, looseness, start_line, None,
    )
}

/// [`break_lines_with_lr_looseness_from_traced`] with character protrusion.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn break_lines_with_lr_looseness_from_traced_protrusion(
    list: &[Node],
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
    initial: &[DirKind],
    looseness: i32,
    start_line: i32,
    protrusion: Option<&dyn Protrusion>,
) -> (Vec<Line>, Vec<DirKind>, String) {
    let (lines, lr, trace, _) = break_lines_with_lr_looseness_from_traced_protrusion_passes(
        list, params, shape, hyphenator, initial, looseness, start_line, protrusion,
    );
    (lines, lr, trace)
}

/// [`break_lines_with_lr_looseness_from_traced_protrusion`], also reporting
/// the number of passes that ran.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn break_lines_with_lr_looseness_from_traced_protrusion_passes(
    list: &[Node],
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
    initial: &[DirKind],
    looseness: i32,
    start_line: i32,
    protrusion: Option<&dyn Protrusion>,
) -> (Vec<Line>, Vec<DirKind>, String, u8) {
    let start_line = start_line.max(1);
    let mut trace = String::new();
    let plan = break_paragraph_owned_looseness_from_impl(
        list.to_vec(),
        params,
        shape,
        hyphenator,
        looseness,
        start_line,
        Some(&mut trace),
        protrusion,
    );
    let BrokenParagraph {
        nodes,
        breaks,
        passes,
        ..
    } = plan;
    let initial: Vec<LrOpen> = initial
        .iter()
        .filter_map(|kind| LrOpen::from_kind(*kind))
        .collect();
    let (lines, lr) =
        build_lines_owned(nodes, &breaks, params, shape, &initial, start_line, protrusion);
    (
        lines,
        lr.iter().map(|open| open.kind()).collect(),
        trace,
        passes,
    )
}

/// [`break_lines_with_lr`] taking ownership of the caller's list.
#[must_use]
pub fn break_lines_with_lr_owned(
    list: Vec<Node>,
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
    initial: &[DirKind],
) -> (Vec<Line>, Vec<DirKind>) {
    break_lines_with_lr_owned_looseness(list, params, shape, hyphenator, initial, 0)
}

/// [`break_lines_with_lr_owned`] honoring `\looseness`.
#[must_use]
pub fn break_lines_with_lr_owned_looseness(
    list: Vec<Node>,
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
    initial: &[DirKind],
    looseness: i32,
) -> (Vec<Line>, Vec<DirKind>) {
    break_lines_with_lr_owned_looseness_from(
        list, params, shape, hyphenator, initial, looseness, 1,
    )
}

/// [`break_lines_with_lr_owned_looseness`] with an explicit paragraph line
/// number start (`\prevgraf + 1`).
#[must_use]
pub fn break_lines_with_lr_owned_looseness_from(
    list: Vec<Node>,
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
    initial: &[DirKind],
    looseness: i32,
    start_line: i32,
) -> (Vec<Line>, Vec<DirKind>) {
    let start_line = start_line.max(1);
    let plan = break_paragraph_owned_looseness_from(
        list,
        params,
        shape,
        hyphenator,
        looseness,
        start_line,
    );
    let BrokenParagraph { nodes, breaks, .. } = plan;
    let initial: Vec<LrOpen> = initial.iter().filter_map(|kind| LrOpen::from_kind(*kind)).collect();
    let (lines, lr) =
        build_lines_owned(nodes, &breaks, params, shape, &initial, start_line, None);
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
    /// How many line-breaking passes ran (1 for a first-pass fit, 2 or 3
    /// when a later pass was tried).
    pub passes: u8,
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
    break_paragraph_looseness(list, params, shape, hyphenator, 0)
}

/// [`break_paragraph`] honoring `\looseness`.
#[must_use]
pub fn break_paragraph_looseness(
    list: &[Node],
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
    looseness: i32,
) -> BrokenParagraph {
    break_paragraph_owned_looseness(list.to_vec(), params, shape, hyphenator, looseness)
}

/// [`break_paragraph_looseness`] starting at paragraph line `start_line`
/// (`\prevgraf + 1`).
#[must_use]
pub fn break_paragraph_looseness_from(
    list: &[Node],
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
    looseness: i32,
    start_line: i32,
) -> BrokenParagraph {
    break_paragraph_owned_looseness_from(
        list.to_vec(),
        params,
        shape,
        hyphenator,
        looseness,
        start_line,
    )
}

/// [`break_paragraph`] taking ownership of the caller's list, so the
/// \parfillskip sentinel is appended without cloning the paragraph.
#[must_use]
pub fn break_paragraph_owned(
    list: Vec<Node>,
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
) -> BrokenParagraph {
    break_paragraph_owned_looseness(list, params, shape, hyphenator, 0)
}

/// [`break_paragraph_owned`] honoring `\looseness`.
#[must_use]
pub fn break_paragraph_owned_looseness(
    list: Vec<Node>,
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
    looseness: i32,
) -> BrokenParagraph {
    break_paragraph_owned_looseness_from(list, params, shape, hyphenator, looseness, 1)
}

/// [`break_paragraph_owned_looseness`] starting at paragraph line
/// `start_line` (`\prevgraf + 1`).  TeX resumes a paragraph interrupted by a
/// display with that line number, so `\parshape`/`\hangindent` widths and
/// line-number classes use the global line number (tex.web:17272).
#[must_use]
pub fn break_paragraph_owned_looseness_from(
    list: Vec<Node>,
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
    looseness: i32,
    start_line: i32,
) -> BrokenParagraph {
    break_paragraph_owned_looseness_from_impl(
        list, params, shape, hyphenator, looseness, start_line, None, None,
    )
}

#[allow(clippy::too_many_arguments)]
fn break_paragraph_owned_looseness_from_impl(
    list: Vec<Node>,
    params: &Params,
    shape: Shape<'_>,
    hyphenator: Option<&Hyphenator>,
    looseness: i32,
    start_line: i32,
    mut trace: Option<&mut String>,
    protrusion: Option<&dyn Protrusion>,
) -> BrokenParagraph {
    let start_line = start_line.max(1);
    let input_len = list.len();
    let plain = with_parfillskip_owned(list, params.par_fillskip);
    let mut scratch = PassScratch::default();
    let mut pass = None;
    let mut done = false;
    let mut passes = 0u8;
    let mut nodes = plain;
    #[cfg(feature = "hyphen")]
    let mut recorded: Option<Vec<(usize, usize)>> = None;
    #[cfg(not(feature = "hyphen"))]
    let recorded: Option<Vec<(usize, usize)>> = None;
    // LuaTeX hyphenates the whole paragraph list before line breaking, so
    // its first pass already sees the automatic discretionaries
    // (luatexdir/tex/linebreak.c:109, lang/texlang.c `new_hyphenation`).
    #[cfg(feature = "hyphen")]
    let mut lua_prehyphenated = false;
    #[cfg(feature = "hyphen")]
    if let Some(h) = hyphenator {
        if h.use_lua_hyphen_data {
            let (broken, ranges) = hyphenate_words_lua(nodes, h);
            nodes = broken;
            recorded = Some(ranges);
            lua_prehyphenated = true;
        }
    }
    #[cfg(not(feature = "hyphen"))]
    let _ = hyphenator;
    if params.pretolerance >= 0 {
        if let Some(out) = trace.as_deref_mut() {
            out.push_str("@firstpass\n");
        }
        passes = passes.saturating_add(1);
        pass = run_pass(
            &nodes,
            params,
            shape,
            params.pretolerance,
            false,
            0,
            looseness,
            start_line,
            protrusion,
            &mut scratch,
            trace.as_deref_mut(),
        );
        done = pass
            .as_ref()
            .is_some_and(|r| looseness == 0 || r.looseness == looseness);
    }
    // TeX and XeTeX insert discretionaries at every hyphen point once,
    // after the first pass failed, before the second pass looks for breaks.
    #[cfg(feature = "hyphen")]
    if !done && !lua_prehyphenated {
        if let Some(h) = hyphenator {
            let (broken, ranges) = hyphenate_words(nodes, h);
            nodes = broken;
            recorded = Some(ranges);
        }
    }
    if !done {
        if params.pretolerance >= 0 {
            if let Some(out) = trace.as_deref_mut() {
                out.push_str("@secondpass\n");
            }
        }
        let final_pass = params.emergency_stretch <= 0;
        passes = passes.saturating_add(1);
        pass = run_pass(
            &nodes,
            params,
            shape,
            params.tolerance,
            final_pass,
            0,
            looseness,
            start_line,
            protrusion,
            &mut scratch,
            trace.as_deref_mut(),
        );
        done = pass.as_ref().is_some_and(|r| {
            looseness == 0 || r.looseness == looseness || final_pass
        });
    }
    if !done {
        if let Some(out) = trace.as_deref_mut() {
            out.push_str("@emergencypass\n");
        }
        passes = passes.saturating_add(1);
        pass = run_pass(
            &nodes,
            params,
            shape,
            params.tolerance,
            true,
            i64::from(params.emergency_stretch),
            looseness,
            start_line,
            protrusion,
            &mut scratch,
            trace,
        );
    }
    let found = pass.is_some();
    let (short, glue) = pass.map_or((0, 0), |p| (p.short, p.glue));
    if !found {
        scratch.path.clear();
        scratch.path.push(nodes.len());
    }
    let path = std::mem::take(&mut scratch.path);
    // e-TeX's `@<Adjust the final line of the paragraph@>` (etex.ch:6220):
    // the parfillskip is widened by the last line's shortfall less its
    // adjustment, and loses its infinite stretch, so the line is set to
    // that width (etex.ch:6220).  The node is the last of the list the
    // passes number -- the sentinel `with_parfillskip_owned` appended.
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
        .map(|&at| {
            let hyphenated = matches!(nodes.get(at), Some(Node::Discretionary(_)));
            Break {
                at,
                hyphenated,
                forced: at == nodes.len()
                    || matches!(nodes.get(at), Some(Node::Penalty(p)) if *p <= EJECT_PENALTY)
                    || matches!(
                        nodes.get(at),
                        Some(Node::Discretionary(d))
                            if d.penalty.unwrap_or(if d.pre.is_empty() {
                                params.ex_hyphen_penalty
                            } else {
                                params.hyphen_penalty
                            }) <= EJECT_PENALTY
                    ),
            }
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
        passes,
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
#[derive(Default)]
struct HyphenScratch {
    chars: Vec<u32>,
    letters: Vec<u8>,
    points: Vec<u8>,
    hyf: Vec<u8>,
}

/// The hyphenation state for the word being scanned: the language and
/// minima a `language_node` last set, and its `\lccode` table (e-TeX's
/// saved codes when `\savinghyphcodes` stored them, otherwise the current
/// document table).
#[cfg(feature = "hyphen")]
struct HyphenLang {
    language: u8,
    left: u8,
    right: u8,
    lccode: [u8; 256],
}

#[cfg(feature = "hyphen")]
impl HyphenLang {
    fn new(h: &Hyphenator<'_>) -> Self {
        let mut state = Self {
            language: h.language,
            left: h.left,
            right: h.right,
            lccode: *h.lccode,
        };
        if let Some(codes) = h.table.hyph_codes(h.language) {
            state.lccode = *codes;
        }
        state
    }

    fn set(&mut self, h: &Hyphenator<'_>, language: u8, left: u8, right: u8) {
        self.language = language;
        self.left = left;
        self.right = right;
        self.lccode = h
            .table
            .hyph_codes(language)
            .map_or(*h.lccode, |codes| *codes);
    }
}

/// Replace nodes with a cheap placeholder as they are moved into `out`.
#[cfg(feature = "hyphen")]
fn move_nodes(out: &mut Vec<Node>, nodes: &mut [Node]) {
    for node in nodes {
        out.push(std::mem::replace(node, Node::SavePos));
    }
}

/// Collect the characters of a word and run the pattern table, leaving the
/// characters, lowercased letters and hyphen points in `scratch`.
#[cfg(feature = "hyphen")]
fn collect_word_points(
    nodes: &[Node],
    h: &Hyphenator,
    lang: &HyphenLang,
    scratch: &mut HyphenScratch,
) -> bool {
    let HyphenScratch {
        chars,
        letters,
        points,
        hyf,
    } = scratch;
    chars.clear();
    for node in nodes {
        match node {
            Node::Glyph(g) => {
                if let Some(letters) =
                    lua_ligature_letters(g.ch).filter(|_| h.use_lua_hyphen_data)
                {
                    chars.extend(letters.iter().copied());
                } else {
                    chars.push(g.ch);
                }
            }
            Node::Ligature(l) => chars.extend(l.components.iter().map(|&c| u32::from(c))),
            Node::Word(w) => {
                for &code in &w.chars {
                    if let Some(letters) =
                        lua_ligature_letters(code).filter(|_| h.use_lua_hyphen_data)
                    {
                        chars.extend(letters.iter().copied());
                    } else {
                        chars.push(code);
                    }
                }
            }
            _ => {}
        }
    }
    letters.clear();
    let lua_data = if h.use_lua_hyphen_data {
        Some(h.table.language_data(lang.language))
    } else {
        None
    };
    let mut left = i32::from(lang.left);
    let mut right = i32::from(lang.right);
    let mut hmin = lua_data.map_or(-1, |data| data.hyphenation_min);
    let mut wordlen = 0i32;
    for &c in chars.iter() {
        let mut length_code = None;
        let letter = if let Some(data) = lua_data {
            match data.hj_codes.get(&c) {
                Some(&0) => 0,
                Some(&code) if code <= 32 => {
                    length_code = Some(if code == 32 { 0 } else { code });
                    if c < 256 {
                        c as u8
                    } else {
                        0
                    }
                }
                Some(&code) if code <= 255 => code as u8,
                Some(_) => 0,
                None if c < 256 => lang.lccode[c as usize],
                None => 0,
            }
        } else if c < 256 {
            lang.lccode[c as usize]
        } else {
            0
        };
        wordlen += 1;
        if let Some(len) = length_code {
            if wordlen <= left {
                left = (left - len + 1).max(1);
            }
            if wordlen >= right {
                right = (right - len + 1).max(1);
            }
            hmin = hmin - len + 1;
            if hmin < 0 {
                right = 1;
            }
        }
        letters.push(letter);
    }
    if lua_data.is_some() && (wordlen < left + right || (hmin > 0 && wordlen < hmin)) {
        points.clear();
        return false;
    }
    // The table fills TeX's hyf array in a reusable buffer: a non-zero value
    // at p means a break between letter p - 1 and letter p, counted from one
    // (tex.web:17558).
    h.table.hyphenate_into(
        lang.language,
        letters,
        left.clamp(0, i32::from(u8::MAX)) as u8,
        right.clamp(0, i32::from(u8::MAX)) as u8,
        hyf,
    );
    points.clear();
    for (p, &value) in hyf.iter().enumerate().skip(1) {
        if value % 2 == 1 {
            points.push(p as u8);
        }
    }
    !points.is_empty()
}

/// Find the first word in this outer run whose hyphenation would change it.
///
/// The probe runs the pattern table only; when it finds no point, the caller
/// keeps the original nodes in place instead of cloning or moving them.  On a
/// hit, `scratch` already holds the changed word's characters and points, so
/// the caller can emit it without running the pattern table twice.
#[cfg(feature = "hyphen")]
fn hyphenate_run_first_change(
    run: &[Node],
    h: &Hyphenator,
    lang: &HyphenLang,
    scratch: &mut HyphenScratch,
) -> Option<(usize, usize)> {
    let mut i = 0;
    while i < run.len() {
        if letter_of(&run[i], &lang.lccode) == 0 {
            i += 1;
            continue;
        }
        let start = i;
        let mut end = i;
        while end < run.len()
            && (letter_of(&run[end], &lang.lccode) != 0
                || is_empty_ligature(&run[end])
                || (is_normal_kern(run, end)
                    && word_letters_follow(run, end + 1, &lang.lccode))
                || word_kern_follows(run, end, &lang.lccode))
        {
            end += 1;
        }
        if collect_word_points(&run[start..end], h, lang, scratch) {
            return Some((start, end));
        }
        i = end;
    }
    None
}

#[cfg(feature = "hyphen")]
fn hyphenate_words(
    mut list: Vec<Node>,
    h: &Hyphenator,
) -> (Vec<Node>, Vec<(usize, usize)>) {
    let mut ranges = Vec::with_capacity(list.len());
    let mut scratch = HyphenScratch::default();
    // `None` keeps the original nodes in `list`; a changed word moves the
    // already-scanned prefix and the rest of the list into `out`.
    let mut out: Option<Vec<Node>> = None;
    let mut i = 0;
    let mut in_math = false;
    let mut lang = HyphenLang::new(h);
    while i < list.len() {
        if let Node::Tag(tag) = &list[i] {
            if let Some((language, left, right)) = decode_language_tag(*tag) {
                lang.set(h, language, left, right);
            }
            if let Some(out_vec) = out.as_mut() {
                out_vec.push(std::mem::replace(&mut list[i], Node::SavePos));
            }
            ranges.push((i, i + 1));
            i += 1;
            continue;
        }
        let math_before = match &list[i] {
            Node::Math(m) => Some(m.before),
            _ => None,
        };
        if let Some(before) = math_before {
            in_math = before;
            if let Some(out_vec) = out.as_mut() {
                out_vec.push(std::mem::replace(&mut list[i], Node::SavePos));
            }
            ranges.push((i, i + 1));
            i += 1;
            continue;
        }
        let dir = match &list[i] {
            Node::Dir(kind) => Some(*kind),
            _ => None,
        };
        if let Some(kind) = dir {
            // The markers `post_line_break` leaves in a built line are
            // formula boundaries too: an unboxed line re-hyphenates its
            // words from where the formula ended, not across it.
            match kind {
                DirKind::BeginM => in_math = true,
                DirKind::EndM => in_math = false,
                _ => {}
            }
            if let Some(out_vec) = out.as_mut() {
                out_vec.push(std::mem::replace(&mut list[i], Node::SavePos));
            }
            ranges.push((i, i + 1));
            i += 1;
            continue;
        }
        if !in_math && matches!(list[i], Node::Glue(_)) {
            if let Some(out_vec) = out.as_mut() {
                out_vec.push(std::mem::replace(&mut list[i], Node::SavePos));
            }
            ranges.push((i, i + 1));
            i += 1;
            let mut word = false;
            while i < list.len() {
                if let Node::Tag(tag) = &list[i] {
                    if let Some((language, left, right)) = decode_language_tag(*tag) {
                        lang.set(h, language, left, right);
                    }
                }
                let skip = match &list[i] {
                    // A kern tag belongs to the kern that follows it, so
                    // stop here and leave a non-normal kern's word alone.
                    Node::Tag(tag) => !is_kern_tag(*tag),
                    Node::Kern(_) => is_normal_kern(&list, i),
                    Node::Special(_) | Node::Write(_) | Node::SavePos => true,
                    _ => is_lr_direction(&list[i]),
                };
                if skip {
                    if let Some(out_vec) = out.as_mut() {
                        out_vec.push(std::mem::replace(&mut list[i], Node::SavePos));
                    }
                    ranges.push((i, i + 1));
                    i += 1;
                    continue;
                }
                // The pre-hyphenation loop skips punctuation and other
                // non-letter characters (`s := link(glue)`; tex.web:17570):
                // `` `normal' `` hyphenates the `normal`, while a
                // discretionary or other node that cannot stand before a
                // word aborts the attempt.
                match &list[i] {
                    Node::Glyph(g)
                        if g.ch < 256 && lang.lccode[g.ch as usize] == 0 =>
                    {
                        if let Some(out_vec) = out.as_mut() {
                            out_vec.push(std::mem::replace(&mut list[i], Node::SavePos));
                        }
                        ranges.push((i, i + 1));
                        i += 1;
                        continue;
                    }
                    Node::Ligature(l) if l.components.is_empty() => {
                        if let Some(out_vec) = out.as_mut() {
                            out_vec.push(std::mem::replace(&mut list[i], Node::SavePos));
                        }
                        ranges.push((i, i + 1));
                        i += 1;
                        continue;
                    }
                    Node::Ligature(l) => {
                        if lang.lccode[usize::from(l.components[0])] == 0 {
                            if let Some(out_vec) = out.as_mut() {
                                out_vec.push(std::mem::replace(&mut list[i], Node::SavePos));
                            }
                            ranges.push((i, i + 1));
                            i += 1;
                            continue;
                        }
                        word = true;
                    }
                    _ => {
                        word = letter_of(&list[i], &lang.lccode) != 0;
                    }
                }
                break;
            }
            if word && i < list.len() {
                // The word runs to the last letter, and a normal kern
                // between two letters is part of it (tex.web:17572).
                // Stopping at that kern hyphenates "appro" and leaves
                // "ximation" with no points at all -- which is exactly the
                // choice that made tutorial-map/007 break "Approximation"
                // after two letters.
                let start = i;
                let mut end = i;
                while end < list.len()
                    && (letter_of(&list[end], &lang.lccode) != 0
                        || is_empty_ligature(&list[end])
                        || (is_normal_kern(&list, end)
                            && word_letters_follow(&list, end + 1, &lang.lccode))
                        || word_kern_follows(&list, end, &lang.lccode))
                {
                    end += 1;
                }
                i = end;
                // Every node the run produces -- a hyphen, a re-set piece,
                // or a character that stayed -- came from the whole word, so
                // they all map to its range.
                if !hyphenation_allowed_after(&list, end) {
                    if let Some(out_vec) = out.as_mut() {
                        for node in list.iter_mut().take(end).skip(start) {
                            out_vec.push(std::mem::replace(node, Node::SavePos));
                        }
                    }
                    ranges.extend(std::iter::repeat((start, end)).take(end - start));
                } else if let Some(out_vec) = out.as_mut() {
                    let before = out_vec.len();
                    hyphenate_run_owned(&mut list[start..end], h, &lang, &mut scratch, out_vec);
                    let produced = out_vec.len() - before;
                    ranges.extend(std::iter::repeat((start, end)).take(produced));
                } else if let Some((changed_start, changed_end)) =
                    hyphenate_run_first_change(&list[start..end], h, &lang, &mut scratch)
                {
                    let global_changed = start + changed_start;
                    let mut new_out = Vec::with_capacity(list.len());
                    for node in list.iter_mut().take(global_changed) {
                        new_out.push(std::mem::replace(node, Node::SavePos));
                    }
                    ranges.extend(std::iter::repeat((start, end)).take(changed_start));
                    let before = new_out.len();
                    hyphenate_word_emit(
                        &mut list[global_changed..start + changed_end],
                        h,
                        &lang,
                        &mut scratch,
                        &mut new_out,
                    );
                    let produced = new_out.len() - before;
                    ranges.extend(std::iter::repeat((start, end)).take(produced));
                    let before = new_out.len();
                    hyphenate_run_owned(
                        &mut list[start + changed_end..end],
                        h,
                        &lang,
                        &mut scratch,
                        &mut new_out,
                    );
                    let produced = new_out.len() - before;
                    ranges.extend(std::iter::repeat((start, end)).take(produced));
                    out = Some(new_out);
                } else {
                    ranges.extend(std::iter::repeat((start, end)).take(end - start));
                }
            }
            continue;
        }
        if let Some(out_vec) = out.as_mut() {
            out_vec.push(std::mem::replace(&mut list[i], Node::SavePos));
        }
        ranges.push((i, i + 1));
        i += 1;
    }
    (out.unwrap_or(list), ranges)
}

/// A ligature node whose ligature program output has no characters (a
/// boundary-only ligature): TeX's hyphenation skips it and keeps the word
/// together (tex.web:17556, 17593).
/// An LR direction marker (`\beginL`, `\endL`, `\beginR`, `\endR`):
/// TeX's pre-hyphenation and post-word checks skip these math nodes
/// (etex.ch:2029, 2066).
#[cfg(feature = "hyphen")]
fn is_lr_direction(node: &Node) -> bool {
    matches!(
        node,
        Node::Dir(
            DirKind::BeginL | DirKind::EndL | DirKind::BeginR | DirKind::EndR
        )
    )
}

#[cfg(feature = "hyphen")]
fn is_empty_ligature(node: &Node) -> bool {
    matches!(node, Node::Ligature(l) if l.components.is_empty())
}

/// The ASCII letters behind a Unicode presentation ligature.  LuaTeX
/// hyphenates the characters before shaping, so a glyph node whose nominal
/// is `\u{FB02}` (`fl`) stands for two letters in the hyphenator.
#[cfg(feature = "hyphen")]
fn lua_ligature_letters(c: u32) -> Option<&'static [u32]> {
    const FF: [u32; 2] = [0x66, 0x66];
    const FI: [u32; 2] = [0x66, 0x69];
    const FL: [u32; 2] = [0x66, 0x6C];
    const FFI: [u32; 3] = [0x66, 0x66, 0x69];
    const FFL: [u32; 3] = [0x66, 0x66, 0x6C];
    const ST: [u32; 2] = [0x73, 0x74];
    match c {
        0xFB00 => Some(&FF),
        0xFB01 => Some(&FI),
        0xFB02 => Some(&FL),
        0xFB03 => Some(&FFI),
        0xFB04 => Some(&FFL),
        0xFB05 | 0xFB06 => Some(&ST),
        _ => None,
    }
}

/// Whether `c` is a letter for LuaTeX hyphenation in the current language.
#[cfg(feature = "hyphen")]
fn lua_letter(h: &Hyphenator, lang: &HyphenLang, c: u32) -> bool {
    if c < 256 && lang.lccode[c as usize] != 0 {
        return true;
    }
    if h.use_lua_hyphen_data {
        let data = h.table.language_data(lang.language);
        return data.hj_codes.get(&c).is_some_and(|&code| code != 0);
    }
    false
}

/// Whether `node` starts a word whose first character is a letter.
#[cfg(feature = "hyphen")]
fn lua_letter_node(node: &Node, h: &Hyphenator, lang: &HyphenLang) -> bool {
    match node {
        Node::Glyph(g) => {
            lua_letter(h, lang, g.ch)
                || lua_ligature_letters(g.ch).is_some_and(|letters| {
                    letters.iter().all(|&c| lua_letter(h, lang, c))
                })
        }
        Node::Ligature(l) => {
            l.components
                .first()
                .is_some_and(|&c| lua_letter(h, lang, u32::from(c)))
        }
        Node::Word(w) => w
            .chars
            .first()
            .is_some_and(|&c| lua_letter(h, lang, c)),
        _ => false,
    }
}

/// LuaTeX's `new_hyphenation` (texlang.c): the whole paragraph list is
/// hyphenated before line breaking, every word rather than only the words
/// following glue, and the automatic discretionaries take part in the first
/// pass.  Our native words already carry font-kern tag/kern pairs, which are
/// transparent to LuaTeX's hyphenation because it runs before shaping.
#[cfg(feature = "hyphen")]
fn hyphenate_words_lua(mut list: Vec<Node>, h: &Hyphenator) -> (Vec<Node>, Vec<(usize, usize)>) {
    let mut result = Vec::with_capacity(list.len());
    let mut ranges = Vec::with_capacity(list.len());
    let mut scratch = HyphenScratch::default();
    let mut lang = HyphenLang::new(h);
    let mut i = 0;
    let mut in_math = false;
    let mut start_ok = true;
    while i < list.len() {
        if let Node::Tag(tag) = &list[i] {
            if let Some((language, left, right)) = decode_language_tag(*tag) {
                lang.set(h, language, left, right);
            }
            result.push(std::mem::replace(&mut list[i], Node::SavePos));
            ranges.push((i, i + 1));
            i += 1;
            continue;
        }
        let math_before = match &list[i] {
            Node::Math(m) => Some(m.before),
            _ => None,
        };
        if let Some(before) = math_before {
            in_math = before;
            result.push(std::mem::replace(&mut list[i], Node::SavePos));
            ranges.push((i, i + 1));
            i += 1;
            continue;
        }
        let dir = match &list[i] {
            Node::Dir(kind) => Some(*kind),
            _ => None,
        };
        if let Some(kind) = dir {
            match kind {
                DirKind::BeginM => in_math = true,
                DirKind::EndM => in_math = false,
                _ => {}
            }
            result.push(std::mem::replace(&mut list[i], Node::SavePos));
            ranges.push((i, i + 1));
            i += 1;
            continue;
        }
        if !in_math && start_ok && lua_letter_node(&list[i], h, &lang) {
            let start = i;
            let mut end = i;
            while end < list.len() {
                match &list[end] {
                    Node::Glyph(g) => {
                        let is_letter = lua_letter(h, &lang, g.ch)
                            || lua_ligature_letters(g.ch).is_some_and(|letters| {
                                letters.iter().all(|&c| lua_letter(h, &lang, c))
                            });
                        if !is_letter {
                            break;
                        }
                        end += 1;
                    }
                    Node::Ligature(l) => {
                        if !l.components.is_empty()
                            && !lua_letter(h, &lang, u32::from(l.components[0]))
                        {
                            break;
                        }
                        end += 1;
                    }
                    Node::Word(_) => end += 1,
                    Node::Tag(tag)
                        if *tag == KERN_TAG_FONT
                            && matches!(list.get(end + 1), Some(Node::Kern(_))) =>
                    {
                        if end + 2 >= list.len()
                            || !lua_letter_node(&list[end + 2], h, &lang)
                        {
                            break;
                        }
                        end += 2;
                    }
                    _ => break,
                }
            }
            if end > start {
                let before = result.len();
                let changed = hyphenation_allowed_after(&list, end)
                    && collect_word_points(&list[start..end], h, &lang, &mut scratch);
                if changed {
                    hyphenate_word_emit(
                        &mut list[start..end],
                        h,
                        &lang,
                        &mut scratch,
                        &mut result,
                    );
                    let produced = result.len() - before;
                    ranges.extend(std::iter::repeat((start, end)).take(produced));
                } else {
                    for node in list.iter_mut().take(end).skip(start) {
                        result.push(std::mem::replace(node, Node::SavePos));
                        ranges.push((start, end));
                    }
                }
                i = end;
                start_ok = true;
                continue;
            }
        }
        start_ok = match &list[i] {
            Node::Glue(_) | Node::Leaders(_) => true,
            Node::Kern(_) => {
                let tagged = i
                    .checked_sub(1)
                    .and_then(|k| list.get(k))
                    .is_some_and(|n| matches!(n, Node::Tag(t) if *t == KERN_TAG_FONT));
                tagged || start_ok
            }
            Node::Penalty(_) | Node::Discretionary(_) => false,
            _ => start_ok,
        };
        result.push(std::mem::replace(&mut list[i], Node::SavePos));
        ranges.push((i, i + 1));
        i += 1;
    }
    (result, ranges)
}

/// A LuaTeX font-kern tag opens a kern that stays inside its word.
#[cfg(feature = "hyphen")]
fn is_font_kern_tag(node: &Node) -> bool {
    matches!(node, Node::Tag(KERN_TAG_FONT))
}

/// Whether `from` starts a font-kern tag-kern pair followed by letters.
#[cfg(feature = "hyphen")]
fn word_kern_follows(run: &[Node], from: usize, lccode: &[u8; 256]) -> bool {
    from < run.len()
        && is_font_kern_tag(&run[from])
        && matches!(run.get(from + 1), Some(Node::Kern(_)))
        && word_letters_follow(run, from + 2, lccode)
}

/// Whether the letters continue after `from`, ignoring transparent empty
/// ligature nodes.
#[cfg(feature = "hyphen")]
fn word_letters_follow(run: &[Node], from: usize, lccode: &[u8; 256]) -> bool {
    let mut k = from;
    while k < run.len() && is_empty_ligature(&run[k]) {
        k += 1;
    }
    k < run.len() && letter_of(&run[k], lccode) != 0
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

/// The post-word check of `hyphenate` (tex.web:17637): after the word's last
/// letter TeX keeps scanning char and ligature nodes until it meets something
/// that permits hyphenation.  A discretionary (such as the empty one after an
/// explicit hyphen, tex.web:20182) aborts the attempt, which is why
/// `multiple-line` has no hyphen points in `multiple`.
#[cfg(feature = "hyphen")]
fn hyphenation_allowed_after(list: &[Node], mut at: usize) -> bool {
    loop {
        let Some(node) = list.get(at) else {
            return true;
        };
        match node {
            Node::Glyph(_) | Node::Ligature(_) | Node::Word(_) | Node::Tag(_) => {
                at += 1;
            }
            Node::Dir(_) if is_lr_direction(node) => {
                at += 1;
            }
            Node::Kern(_) => {
                if is_normal_kern(list, at) {
                    at += 1;
                } else {
                    return true;
                }
            }
            Node::Glue(_)
            | Node::Leaders(_)
            | Node::Penalty(_)
            | Node::Ins(_)
            | Node::Adjust(_)
            | Node::Mark(_)
            | Node::Special(_)
            | Node::Write(_)
            | Node::SavePos => return true,
            _ => return false,
        }
    }
}

/// Hyphenate the maximal runs of letters inside one run of nodes.
#[cfg(feature = "hyphen")]
fn hyphenate_run_owned(
    run: &mut [Node],
    h: &Hyphenator,
    lang: &HyphenLang,
    scratch: &mut HyphenScratch,
    out: &mut Vec<Node>,
) {
    let mut i = 0;
    while i < run.len() {
        if letter_of(&run[i], &lang.lccode) == 0 {
            out.push(std::mem::replace(&mut run[i], Node::SavePos));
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
        while end < run.len()
            && (letter_of(&run[end], &lang.lccode) != 0
                || is_empty_ligature(&run[end])
                || (is_normal_kern(run, end)
                    && word_letters_follow(run, end + 1, &lang.lccode))
                || word_kern_follows(run, end, &lang.lccode))
        {
            end += 1;
        }
        hyphenate_word_owned(&mut run[start..end], h, lang, scratch, out);
        i = end;
    }
}

/// A hyphen character in a word's own font, for LuaTeX's per-language
/// hyphen characters.
#[cfg(feature = "hyphen")]
fn lua_hyphen_glyph(h: &Hyphenator, font: u16, ch: i32) -> Option<Node> {
    if !(0..=0xFFFF).contains(&ch) {
        return None;
    }
    let metrics = h.metrics?;
    let tfm = metrics.tfm(font)?;
    let info = tfm.char_info(u16::try_from(ch).ok()?)?;
    Some(Node::glyph(
        font,
        ch as u32,
        Dimensions::new(info.width, info.height, info.depth),
    ))
}

/// One word: find its hyphen points and put a discretionary at each.
///
/// The characters of the word are the glyphs and, for a ligature, the
/// characters it replaced.  When a point falls inside a ligature the word has
/// to be set again around the hyphen, because a ligature that is broken is
/// not the same glyphs on both sides (tex.web:17622); otherwise the nodes are
/// kept and the hyphens go between them.
#[cfg(feature = "hyphen")]
fn hyphenate_word_owned(
    nodes: &mut [Node],
    h: &Hyphenator,
    lang: &HyphenLang,
    scratch: &mut HyphenScratch,
    out: &mut Vec<Node>,
) {
    if !collect_word_points(nodes, h, lang, scratch) {
        move_nodes(out, nodes);
        return;
    }
    hyphenate_word_emit(nodes, h, lang, scratch, out);
}

/// Emit a word whose characters and hyphen points are already in `scratch`.
#[cfg(feature = "hyphen")]
fn hyphenate_word_emit(
    nodes: &mut [Node],
    h: &Hyphenator,
    lang: &HyphenLang,
    scratch: &mut HyphenScratch,
    out: &mut Vec<Node>,
) {
    // TeX inserts the hyphen of the word's own font, not the paragraph's
    // (tex.web:17558, `hyf_char:=hyphen_char[hf]`).
    let font = nodes.iter().find_map(|node| match node {
        Node::Glyph(g) => Some(g.font),
        Node::Ligature(l) => Some(l.font),
        Node::Word(w) => Some(w.font),
        _ => None,
    });
    let (hyphen, post_hyphen) = if h.use_lua_hyphen_data {
        let data = h.table.language_data(lang.language);
        let pre = if data.pre_hyphen_char > 0 {
            font.and_then(|font| lua_hyphen_glyph(h, font, data.pre_hyphen_char))
                .unwrap_or_else(|| h.hyphen.clone())
        } else {
            h.hyphen.clone()
        };
        let post = if data.post_hyphen_char > 0 {
            font.and_then(|font| lua_hyphen_glyph(h, font, data.post_hyphen_char))
        } else {
            None
        };
        (pre, post)
    } else {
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
                        move_nodes(out, nodes);
                        return;
                    }
                },
                // The font forbids hyphenation: \hyphenchar is negative.
                None => {
                    move_nodes(out, nodes);
                    return;
                }
            },
            _ => h.hyphen.clone(),
        };
        (hyphen, None)
    };
    let post_hyphen = post_hyphen.as_ref();
    let post_vec: Vec<Node> = post_hyphen.into_iter().cloned().collect();
    // A native word is one node, so a break inside it can only be made by
    // setting its two halves again (xetex.web:21590).
    if nodes.iter().any(|n| matches!(n, Node::Word(_))) {
        let reset = reset_native(
            &*nodes,
            &scratch.chars,
            &scratch.points,
            h,
            &hyphen,
            post_hyphen,
        );
        if let Some(reset) = reset {
            out.extend(reset);
        } else {
            move_nodes(out, nodes);
        }
        return;
    }
    // TeX deletes a hyphenated word and sets it again around each point, so
    // a discretionary replaces the lig/kern cut it sits in and the unbroken
    // word keeps every ligature and kern that crosses the point
    // (tex.web:17787, `reconstitute`).
    if let (Some(metrics), Some(font)) = (h.metrics, font) {
        if let Some(tfm) = metrics.tfm(font) {
            if let Some(reset) =
                reconstituted(tfm, font, &scratch.chars, &scratch.points, &hyphen, post_hyphen)
            {
                out.extend(reset);
                return;
            }
        }
    }
    if nodes.iter().any(|n| matches!(n, Node::Ligature(_))) {
        let reset = reset_word(
            &*nodes,
            &scratch.chars,
            &scratch.points,
            h,
            &hyphen,
            post_hyphen,
        );
        if let Some(reset) = reset {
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
    let mut chars_before = 0usize;
    for (k, node) in nodes.iter_mut().enumerate() {
        let at = chars_before as u8;
        if k > 0 && scratch.points.contains(&at) && inserted != Some(at) {
            out.push(Node::disc(
                vec![hyphen.clone()],
                post_vec.clone(),
                Vec::new(),
            ));
            inserted = Some(at);
        }
        let added = match &*node {
            Node::Glyph(g) => lua_ligature_letters(g.ch)
                .filter(|_| h.use_lua_hyphen_data)
                .map_or(1, <[_]>::len),
            Node::Ligature(l) => l.components.len(),
            Node::Word(w) => w
                .chars
                .iter()
                .map(|&code| {
                    lua_ligature_letters(code)
                        .filter(|_| h.use_lua_hyphen_data)
                        .map_or(1, <[_]>::len)
                })
                .sum(),
            _ => 0,
        };
        out.push(std::mem::replace(node, Node::SavePos));
        chars_before += added;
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
    post_hyphen: Option<&Node>,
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
        let post_extra: Vec<Node> = post_hyphen.into_iter().cloned().collect();
        let before = first < cut.end || matches!(cut.major.last(), Some(Piece::Kern(_)));
        if before {
            let mut left = chars[cut.start..=first].to_vec();
            left.push(hchar);
            let pre = pieces(set_word(tfm, &left, false), font);
            let mut post = post_extra.clone();
            post.extend(pieces(
                set_word(tfm, &chars[first + 1..=cut.end], false),
                font,
            ));
            out.push(Node::disc(pre, post, pieces(cut.major.clone(), font)));
        } else {
            out.extend(pieces(cut.major.clone(), font));
        }
        // TeX reconstitutes the hyphen with the font's right boundary
        // character, which can turn it into a boundary ligature (etrip's
        // `1` + boundary is `1` then a ligature `7`).
        let hyphen_pre = pieces(set_word(tfm, &[hchar], false), font);
        for &after in &at[usize::from(before)..] {
            let _ = after;
            out.push(Node::disc(
                hyphen_pre.clone(),
                post_extra.clone(),
                Vec::new(),
            ));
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
    post_hyphen: Option<&Node>,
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
        out.push(Node::disc(
            vec![hyphen.clone()],
            post_hyphen.into_iter().cloned().collect(),
            Vec::new(),
        ));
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
    post_hyphen: Option<&Node>,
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
        out.push(Node::disc(
            vec![hyphen.clone()],
            post_hyphen.into_iter().cloned().collect(),
            Vec::new(),
        ));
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

fn margin_nodes(width: i32, side: MarginSide) -> [Node; 2] {
    let tag = match side {
        MarginSide::Left => KERN_TAG_LEFT_MARGIN,
        MarginSide::Right => KERN_TAG_RIGHT_MARGIN,
    };
    [Node::Tag(tag), Node::Kern(-width)]
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BreakSite {
    Final,
    Glue,
    Penalty,
    DiscPre,
    DiscEmpty,
    KernOrMath,
    Other,
}

fn insert_right_margin_kern(
    nodes: &mut Vec<Node>,
    content_start: usize,
    site: BreakSite,
    protrusion: &dyn Protrusion,
) {
    let len = nodes.len();
    if len <= content_start {
        return;
    }
    let search_before = |anchor: usize| -> i32 {
        if anchor <= content_start {
            0
        } else {
            find_right_skipable(nodes, anchor - 1, content_start, protrusion).unwrap_or(0)
        }
    };
    let (anchor, width) = match site {
        BreakSite::Final | BreakSite::Penalty | BreakSite::KernOrMath | BreakSite::DiscEmpty => {
            let anchor = len - 1;
            (anchor, search_before(anchor))
        }
        BreakSite::DiscPre => {
            let width = protrusion.right_width(&nodes[len - 1]);
            (len, width)
        }
        BreakSite::Glue | BreakSite::Other => (len, search_before(len)),
    };
    if width != 0 {
        nodes.splice(anchor..anchor, margin_nodes(width, MarginSide::Right));
    }
}

fn insert_left_margin_kern(
    nodes: &mut Vec<Node>,
    content_start: usize,
    protrusion: &dyn Protrusion,
) {
    let width = find_left_skipable(nodes, content_start, protrusion).unwrap_or(0);
    if width != 0 {
        nodes.splice(
            content_start..content_start,
            margin_nodes(width, MarginSide::Left),
        );
    }
}

/// "post_line_break" (tex.web:17260): cut the list at the chosen breaks,
/// moving the nodes into the lines instead of cloning them.
fn build_lines_owned(
    mut list: Vec<Node>,
    breaks: &[Break],
    params: &Params,
    shape: Shape<'_>,
    initial: &[LrOpen],
    start_line: i32,
    protrusion: Option<&dyn Protrusion>,
) -> (Vec<Line>, Vec<LrOpen>) {
    let mut lines = Vec::with_capacity(breaks.len());
    let mut from: Option<usize> = None;
    let mut line_number: i32 = start_line.max(1);
    // e-TeX carries the LR stack from one line to the next, so a formula or
    // a direction run that spans a break is closed at the end of one line
    // and opened again at the start of the next (etex.ch:3838-3845).
    let mut lr: Vec<LrOpen> = initial.to_vec();
    let mut next_post: Vec<Node> = Vec::new();
    let mut had_post = false;
    for brk in breaks {
        let end = brk.at;
        let break_site = match list.get(end) {
            None => BreakSite::Final,
            Some(Node::Glue(_)) => BreakSite::Glue,
            Some(Node::Penalty(_)) => BreakSite::Penalty,
            Some(Node::Discretionary(d)) if d.pre.is_empty() => BreakSite::DiscEmpty,
            Some(Node::Discretionary(_)) => BreakSite::DiscPre,
            Some(Node::Kern(_) | Node::Math(_) | Node::Dir(_)) => BreakSite::KernOrMath,
            Some(_) => BreakSite::Other,
        };
        // TeX compares the specification with zero_glue, and scan_glue hands
        // back zero_glue for anything whose three dimensions are zero, so a
        // zero \leftskip adds no node however it was written (tex.web:8529).
        let left = params.left_skip;
        let has_left = left.width != 0 || left.stretch != 0 || left.shrink != 0;
        let start = match from {
            None => 0,
            Some(at) if had_post => at + 1,
            Some(at) => {
                let mut i = at + 1;
                while i < list.len() && discardable_at(&list, i) {
                    i += 1;
                }
                i
            }
        };
        let mut nodes = Vec::with_capacity(
            end.saturating_sub(start)
                + next_post.len()
                + usize::from(has_left)
                + 2,
        );
        if has_left {
            nodes.push(Node::glue(left));
        }
        // The post-break text of a discretionary opens the line.
        if from.is_some() && had_post {
            nodes.append(&mut next_post);
        } else {
            next_post.clear();
        }
        let mut i = start;
        while i < end {
            let node = std::mem::replace(&mut list[i], Node::SavePos);
            match node {
                Node::Discretionary(d) => {
                    let Discretionary {
                        pre,
                        post,
                        replace,
                        replace_count,
                        penalty: _,
                    } = *d;
                    let count = if replace.is_empty() {
                        replace_count
                    } else {
                        u32::try_from(replace.len()).unwrap_or(u32::MAX)
                    };
                    nodes.push(Node::disc_with_count(pre, post, count));
                    nodes.extend(replace);
                }
                node => nodes.push(node),
            }
            i += 1;
        }
        let mut hyphenated = false;
        // The pre-break text of the discretionary at the break closes it.
        if end < list.len() {
            let break_node = std::mem::replace(&mut list[end], Node::SavePos);
            match break_node {
                Node::Discretionary(d) => {
                    hyphenated = true;
                    let Discretionary {
                        pre,
                        post,
                        replace,
                        replace_count: _,
                        penalty: _,
                    } = *d;
                    let _ = replace;
                    // TeX leaves the discretionary node at the break with
                    // empty pre/post lists (the transplant moved them),
                    // followed by the pre-break list (tex.web:17381-17397).
                    nodes.push(Node::disc(Vec::new(), Vec::new(), Vec::new()));
                    nodes.extend(pre);
                    had_post = !post.is_empty();
                    next_post = post;
                }
                // A break taken at a penalty keeps the penalty node, which
                // sits before the rightskip glue in the packed line.  A glue
                // break drops the glue, and a discretionary replaces itself.
                // A break at a kern or a maths boundary keeps the node with
                // its width zeroed (tex.web:17353: `width(q):=0`).
                node @ Node::Penalty(_) => {
                    nodes.push(node);
                    had_post = false;
                    next_post.clear();
                }
                Node::Kern(_) => {
                    nodes.push(Node::kern(0));
                    had_post = false;
                    next_post.clear();
                }
                Node::Math(m) => {
                    nodes.push(Node::Math(MathNode { width: 0, ..m }));
                    had_post = false;
                    next_post.clear();
                }
                node @ Node::Dir(_) => {
                    nodes.push(node);
                    had_post = false;
                    next_post.clear();
                }
                _ => {
                    had_post = false;
                    next_post.clear();
                }
            }
        } else {
            had_post = false;
            next_post.clear();
        }
        let content_start = usize::from(has_left);
        if let Some(protrusion) = protrusion {
            insert_right_margin_kern(&mut nodes, content_start, break_site, protrusion);
        }
        // \rightskip takes the place of the glue the break removed, and
        // \leftskip opens every line, the first one too: \parindent is what
        // only the first line gets (tex.web:17380, 17408).
        nodes.push(Node::glue(params.right_skip));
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
        if let Some(protrusion) = protrusion {
            insert_left_margin_kern(&mut nodes, content_start, protrusion);
        }
        let sums = list_sums(&nodes);
        let (_, width) = shape.at(line_number, params.width);
        let shortfall = i64::from(width) - sums.width;
        let (badness, _) = badness_and_fit(shortfall, &sums);
        lines.push(Line {
            nodes,
            badness,
            overfull: shortfall < 0 && -shortfall > sums.shrink,
            hyphenated,
        });
        from = Some(end);
        line_number = line_number.saturating_add(1);
    }
    (lines, lr)
}
