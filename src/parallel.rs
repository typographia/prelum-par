//! Owned paragraph snapshots and deterministic batch/parallel layout.
//!
//! A [`ParJob`] owns everything one independent paragraph layout needs; no
//! interpreter, font-library or other shared mutable state is reachable from
//! it.  [`layout_paragraphs_parallel`] runs a batch with rayon when the
//! non-default `rayon` feature is enabled (native targets only) and falls
//! back to the same sequential loop otherwise.  Either way results come back
//! in input order and every job runs the same [`crate::break_lines_with_lr`]
//! path, so enabling the feature does not change a single line.

use crate::{break_lines_with_lr_owned_looseness_from, Line, Params, Shape};
use prelum_box::{DirKind, Node, Scaled};

#[cfg(all(feature = "rayon", target_arch = "wasm32"))]
compile_error!(
    "prelum-par's `rayon` feature is not supported on wasm32; keep paragraph layout single-threaded"
);

#[cfg(feature = "hyphen")]
use crate::{FontMetrics, Hyphenator, Reshape};
#[cfg(feature = "hyphen")]
use prelum_hyphen::Hyphenation;
#[cfg(feature = "hyphen")]
use std::fmt;
#[cfg(feature = "hyphen")]
use std::sync::Arc;

/// An owned, thread-safe snapshot of a paragraph hyphenator.
///
/// The borrowed [`Hyphenator`] points at interpreter-owned tables, metrics
/// and reshaping hooks.  This snapshot owns the pattern table and letter
/// codes and keeps the optional metrics/reshape providers behind `Arc`, so a
/// [`ParJob`] can be sent to another thread.
#[cfg(feature = "hyphen")]
#[derive(Clone)]
pub struct ParHyphenator {
    pub(crate) inner: Arc<ParHyphenatorInner>,
}

#[cfg(feature = "hyphen")]
#[derive(Clone)]
pub(crate) struct ParHyphenatorInner {
    pub(crate) table: Hyphenation,
    pub(crate) lccode: [u8; 256],
    pub(crate) language: u8,
    pub(crate) left: u8,
    pub(crate) right: u8,
    pub(crate) hyphen: Node,
    /// See [`Hyphenator::use_lua_hyphen_data`].
    pub(crate) use_lua_hyphen_data: bool,
    pub(crate) metrics: Option<Arc<dyn FontMetrics + Send + Sync>>,
    pub(crate) reshape: Option<Arc<dyn Reshape + Send + Sync>>,
}

#[cfg(feature = "hyphen")]
impl fmt::Debug for ParHyphenator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = &*self.inner;
        f.debug_struct("ParHyphenator")
            .field("language", &inner.language)
            .field("left", &inner.left)
            .field("right", &inner.right)
            .field("has_metrics", &inner.metrics.is_some())
            .field("has_reshape", &inner.reshape.is_some())
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "hyphen")]
impl ParHyphenator {
    /// Snapshot a hyphenator's table and settings.  `metrics` and `reshape`
    /// start out absent; attach them with [`Self::with_metrics`] and
    /// [`Self::with_reshape`] when a parallel word may need TFM re-setting.
    #[must_use]
    pub fn new(
        table: Hyphenation,
        lccode: [u8; 256],
        language: u8,
        left: u8,
        right: u8,
        hyphen: Node,
    ) -> Self {
        Self {
            inner: Arc::new(ParHyphenatorInner {
                table,
                lccode,
                language,
                left,
                right,
                hyphen,
                use_lua_hyphen_data: false,
                metrics: None,
                reshape: None,
            }),
        }
    }

    /// Attach the thread-safe metrics snapshot used to re-set a word broken
    /// inside a ligature or kern program.
    #[must_use]
    pub fn with_metrics<M>(mut self, metrics: Arc<M>) -> Self
    where
        M: FontMetrics + Send + Sync + 'static,
    {
        let metrics: Arc<dyn FontMetrics + Send + Sync> = metrics;
        Arc::make_mut(&mut self.inner).metrics = Some(metrics);
        self
    }

    /// Attach the thread-safe native-word reshaper used when a hyphen breaks
    /// a `Node::Word`.
    #[must_use]
    pub fn with_reshape<R>(mut self, reshape: Arc<R>) -> Self
    where
        R: Reshape + Send + Sync + 'static,
    {
        let reshape: Arc<dyn Reshape + Send + Sync> = reshape;
        Arc::make_mut(&mut self.inner).reshape = Some(reshape);
        self
    }

    /// Use the per-language LuaTeX hyphenation data in the table.
    #[must_use]
    pub fn with_lua_hyphen_data(mut self, use_data: bool) -> Self {
        Arc::make_mut(&mut self.inner).use_lua_hyphen_data = use_data;
        self
    }

    fn borrowed(&self) -> Hyphenator<'_> {
        let inner = &*self.inner;
        Hyphenator {
            table: &inner.table,
            lccode: &inner.lccode,
            language: inner.language,
            left: inner.left,
            right: inner.right,
            hyphen: inner.hyphen.clone(),
            use_lua_hyphen_data: inner.use_lua_hyphen_data,
            metrics: inner.metrics.as_deref().map(|m| m as &dyn FontMetrics),
            reshape: inner.reshape.as_deref().map(|r| r as &dyn Reshape),
        }
    }
}

/// No owned hyphenator can exist when the `hyphen` feature is off.
#[cfg(not(feature = "hyphen"))]
#[derive(Clone, Debug)]
pub enum ParHyphenator {
    #[doc(hidden)]
    Never(core::convert::Infallible),
}

/// A pure, owned input snapshot for laying out one independent paragraph.
#[derive(Clone, Debug)]
pub struct ParJob {
    /// The paragraph's node list, without `\parfillskip` (the breaker adds
    /// it, as the borrowed entry points do).
    pub nodes: Vec<Node>,
    /// Paragraph parameters (`\hsize`, tolerance, penalties, ...).
    pub params: Params,
    /// Owned copy of `Shape::lines` (`\parshape` or hanging widths).
    pub shape_lines: Vec<(Scaled, Scaled)>,
    /// Owned `Shape::hang_after`.
    pub hang_after: i32,
    /// Owned `Shape::hang_indent`.
    pub hang_indent: Scaled,
    /// `\looseness`.
    pub looseness: i32,
    /// The line number the paragraph starts at (`\prevgraf + 1`); one for a
    /// fresh paragraph.
    pub start_line: i32,
    /// Open e-TeX LR directions, outermost first, at the paragraph start.
    pub initial_lr: Vec<DirKind>,
    /// Optional owned hyphenator snapshot; ignored when `hyphen` is off.
    pub hyphenator: Option<ParHyphenator>,
}

impl ParJob {
    /// Snapshot a paragraph and its borrowed shape.
    #[must_use]
    pub fn new(nodes: Vec<Node>, params: Params, shape: Shape<'_>) -> Self {
        Self {
            nodes,
            params,
            shape_lines: shape.lines.to_vec(),
            hang_after: shape.hang_after,
            hang_indent: shape.hang_indent,
            looseness: 0,
            start_line: 1,
            initial_lr: Vec::new(),
            hyphenator: None,
        }
    }

    /// Set `\looseness` for this job.
    #[must_use]
    pub fn with_looseness(mut self, looseness: i32) -> Self {
        self.looseness = looseness;
        self
    }

    /// Set the paragraph's starting line number (`\prevgraf + 1`).
    #[must_use]
    pub fn with_start_line(mut self, start_line: i32) -> Self {
        self.start_line = start_line.max(1);
        self
    }

    /// Set the open LR directions the paragraph starts with.
    #[must_use]
    pub fn with_initial_lr(mut self, initial_lr: Vec<DirKind>) -> Self {
        self.initial_lr = initial_lr;
        self
    }

    /// Attach an owned hyphenator snapshot.  With the `hyphen` feature off
    /// the uninhabited type makes this only meaningful as `None`.
    #[must_use]
    pub fn with_hyphenator(mut self, hyphenator: Option<ParHyphenator>) -> Self {
        self.hyphenator = hyphenator;
        self
    }

    /// The borrowed shape view reconstructed from the owned snapshot.
    #[must_use]
    pub fn shape(&self) -> Shape<'_> {
        Shape {
            lines: &self.shape_lines,
            hang_after: self.hang_after,
            hang_indent: self.hang_indent,
        }
    }
}

/// The lines and resumed LR stack produced for one [`ParJob`].
///
/// Results correspond one-to-one with the input jobs and stay in source
/// order.  `prelum-par` currently emits no warnings or diagnostics; any
/// future diagnostic stream must be sorted by line/source position here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParResult {
    /// The broken lines, with their nodes in reading order.
    pub lines: Vec<Line>,
    /// The e-TeX LR directions still open at the paragraph end.
    pub lr_stack: Vec<DirKind>,
}

/// Lay out one independent paragraph from its owned snapshot.
///
/// The job's nodes are consumed and moved into the resulting lines, just as
/// in [`crate::break_lines_with_lr_owned`].
#[must_use]
pub fn layout_paragraph(job: ParJob) -> ParResult {
    let ParJob {
        nodes,
        params,
        shape_lines,
        hang_after,
        hang_indent,
        looseness,
        start_line,
        initial_lr,
        hyphenator,
    } = job;
    let shape = Shape {
        lines: &shape_lines,
        hang_after,
        hang_indent,
    };
    #[cfg(feature = "hyphen")]
    let borrowed = hyphenator.as_ref().map(ParHyphenator::borrowed);
    #[cfg(not(feature = "hyphen"))]
    let _ = hyphenator;
    #[cfg(feature = "hyphen")]
    let (lines, lr_stack) = break_lines_with_lr_owned_looseness_from(
        nodes,
        &params,
        shape,
        borrowed.as_ref(),
        &initial_lr,
        looseness,
        start_line,
    );
    #[cfg(not(feature = "hyphen"))]
    let (lines, lr_stack) = break_lines_with_lr_owned_looseness_from(
        nodes,
        &params,
        shape,
        None,
        &initial_lr,
        looseness,
        start_line,
    );
    ParResult { lines, lr_stack }
}

impl ParJob {
    /// Consume this job and lay out its paragraph.
    #[must_use]
    pub fn layout(self) -> ParResult {
        layout_paragraph(self)
    }
}

/// Lay out a batch of independent paragraphs sequentially, preserving input
/// order.
#[must_use]
pub fn layout_paragraphs(jobs: Vec<ParJob>) -> Vec<ParResult> {
    jobs.into_iter().map(layout_paragraph).collect()
}

/// Lay out a batch of independent paragraphs, preserving input order.
///
/// With the non-default `rayon` feature on a native target the jobs run on
/// rayon's pool; otherwise this is [`layout_paragraphs`].  Rayon's indexed
/// collect keeps `results[i]` equal to `layout_paragraph(jobs[i])`, and no
/// unordered map or shared mutable state is involved.
#[must_use]
pub fn layout_paragraphs_parallel(jobs: Vec<ParJob>) -> Vec<ParResult> {
    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    {
        use rayon::prelude::*;
        jobs.into_par_iter().map(layout_paragraph).collect()
    }
    #[cfg(not(all(feature = "rayon", not(target_arch = "wasm32"))))]
    {
        layout_paragraphs(jobs)
    }
}
