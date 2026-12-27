//! Digest-keyed memoisation for pure owned paragraph layout.
//!
//! The key is a canonical SHA-256 digest of the complete [`ParJob`] snapshot
//! (every node field, paragraph parameter, shape field, looseness, starting
//! line, LR stack and hyphenator state) plus a caller-supplied context digest
//! for hidden providers (TFM metrics and the native-word reshaper behind
//! `Arc<dyn FontMetrics>`/`Arc<dyn Reshape>`).  The cache itself is a bounded
//! [`prelum_input::Memo`] with logical-clock LRU eviction, no globals and a
//! zero-capacity mode that always computes cold.

use prelum_box::{DirKind, Glue, HList, Ins, LeaderKind, Leaders, Node, Scaled, Sign, VList};
use prelum_input::{Digest, Memo, MemoStats, Sha256};

use crate::parallel::{layout_paragraph, ParJob, ParResult};

/// Domain separator for paragraph-layout keys.
const PAR_JOB_DOMAIN: &[u8] = b"prelum-par:par-job:v1\0";

struct KeyHasher {
    hasher: Sha256,
}

impl KeyHasher {
    fn new(domain: &[u8]) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(&(domain.len() as u64).to_le_bytes());
        hasher.update(domain);
        Self { hasher }
    }

    fn u8(&mut self, value: u8) {
        self.hasher.update(&[value]);
    }

    fn bool(&mut self, value: bool) {
        self.u8(u8::from(value));
    }

    fn u16(&mut self, value: u16) {
        self.hasher.update(&value.to_le_bytes());
    }

    fn u32(&mut self, value: u32) {
        self.hasher.update(&value.to_le_bytes());
    }

    fn i32(&mut self, value: i32) {
        self.hasher.update(&value.to_le_bytes());
    }

    fn u64(&mut self, value: u64) {
        self.hasher.update(&value.to_le_bytes());
    }

    fn bytes(&mut self, bytes: &[u8]) {
        self.u64(bytes.len() as u64);
        self.hasher.update(bytes);
    }

    fn list<T>(&mut self, items: &[T], mut each: impl FnMut(&mut Self, &T)) {
        self.u64(items.len() as u64);
        for item in items {
            each(self, item);
        }
    }

    fn digest(&mut self, digest: Digest) {
        self.hasher.update(digest.as_bytes());
    }

    fn finish(self) -> Digest {
        self.hasher.finish()
    }
}

fn encode_dims(h: &mut KeyHasher, width: Scaled, height: Scaled, depth: Scaled) {
    h.i32(width);
    h.i32(height);
    h.i32(depth);
}

fn encode_dims_value(h: &mut KeyHasher, dims: prelum_box::Dimensions) {
    encode_dims(h, dims.width, dims.height, dims.depth);
}

fn encode_glue(h: &mut KeyHasher, glue: &Glue) {
    h.i32(glue.width);
    h.i32(glue.stretch);
    h.i32(glue.shrink);
    h.u8(glue.stretch_order.index() as u8);
    h.u8(glue.shrink_order.index() as u8);
    match glue.name {
        None => h.u8(0),
        Some(name) => {
            h.u8(1);
            h.bytes(name);
        }
    }
}

fn encode_setting(h: &mut KeyHasher, setting: prelum_box::GlueSetting) {
    h.u8(match setting.sign {
        Sign::Normal => 0,
        Sign::Stretching => 1,
        Sign::Shrinking => 2,
    });
    h.u8(setting.order.index() as u8);
    h.u64(setting.ratio.num() as u64);
    h.u64(setting.ratio.den() as u64);
}

fn encode_hlist(h: &mut KeyHasher, list: &HList) {
    h.list(&list.list, encode_node);
    encode_dims_value(h, list.dims);
    h.i32(list.shift);
    encode_setting(h, list.setting);
}

fn encode_vlist(h: &mut KeyHasher, list: &VList) {
    h.list(&list.list, encode_node);
    encode_dims_value(h, list.dims);
    h.i32(list.shift);
    encode_setting(h, list.setting);
}

fn encode_node(h: &mut KeyHasher, node: &Node) {
    match node {
        Node::HList(list) => {
            h.u8(1);
            encode_hlist(h, list);
        }
        Node::VList(list) => {
            h.u8(2);
            encode_vlist(h, list);
        }
        Node::Rule(rule) => {
            h.u8(3);
            encode_dims_value(h, rule.dims);
        }
        Node::Glyph(glyph) => {
            h.u8(4);
            h.u16(glyph.font);
            h.u32(glyph.ch);
            encode_dims_value(h, glyph.dims);
        }
        Node::Ligature(lig) => {
            h.u8(5);
            h.u16(lig.font);
            h.u32(lig.ch);
            encode_dims_value(h, lig.dims);
            h.bytes(&lig.components);
            h.u8(lig.boundaries);
        }
        Node::Word(word) => {
            h.u8(6);
            h.u16(word.font);
            h.list(&word.chars, |h, ch| h.u32(*ch));
            h.list(&word.glyphs, |h, glyph| {
                h.u16(glyph.glyph);
                h.i32(glyph.advance);
                h.i32(glyph.x_offset);
                h.i32(glyph.y_offset);
                h.u32(glyph.cluster);
            });
            encode_dims_value(h, word.dims);
            h.bool(word.right_to_left);
        }
        Node::Glue(glue) => {
            h.u8(7);
            encode_glue(h, glue);
        }
        Node::Kern(width) => {
            h.u8(8);
            h.i32(*width);
        }
        Node::Penalty(value) => {
            h.u8(9);
            h.i32(*value);
        }
        Node::Discretionary(disc) => {
            h.u8(10);
            h.list(&disc.pre, encode_node);
            h.list(&disc.post, encode_node);
            h.list(&disc.replace, encode_node);
            h.u32(disc.replace_count);
        }
        Node::Ins(ins) => {
            h.u8(11);
            encode_ins(h, ins);
        }
        Node::Leaders(leaders) => {
            h.u8(12);
            encode_leaders(h, leaders);
        }
        Node::Mark(mark) => {
            h.u8(13);
            let rendered = format!("{mark:?}");
            h.bytes(rendered.as_bytes());
        }
        Node::Adjust(list) => {
            h.u8(14);
            h.list(list, encode_node);
        }
        Node::Special(special) => {
            h.u8(15);
            h.bytes(&special.text);
        }
        Node::Write(write) => {
            h.u8(16);
            let rendered = format!("{write:?}");
            h.bytes(rendered.as_bytes());
        }
        Node::SavePos => h.u8(17),
        Node::Math(math) => {
            h.u8(18);
            h.bool(math.before);
            h.i32(math.width);
        }
        Node::Dir(kind) => {
            h.u8(19);
            h.u8(dir_code(*kind));
        }
        Node::Tag(tag) => {
            h.u8(20);
            h.u32(*tag);
        }
    }
}

fn dir_code(kind: DirKind) -> u8 {
    match kind {
        DirKind::BeginL => 0,
        DirKind::EndL => 1,
        DirKind::BeginR => 2,
        DirKind::EndR => 3,
        DirKind::BeginM => 4,
        DirKind::EndM => 5,
    }
}

fn encode_ins(h: &mut KeyHasher, ins: &Ins) {
    h.u8(ins.class);
    h.list(&ins.list, encode_node);
    h.i32(ins.height);
    encode_glue(h, &ins.split_top);
    h.i32(ins.split_depth);
    h.i32(ins.float_cost);
}

fn encode_leaders(h: &mut KeyHasher, leaders: &Leaders) {
    h.u8(match leaders.kind {
        LeaderKind::Normal => 0,
        LeaderKind::Centered => 1,
        LeaderKind::Expanded => 2,
        LeaderKind::Global => 3,
    });
    encode_glue(h, &leaders.glue);
    encode_node(h, &leaders.leader);
}

fn encode_params(h: &mut KeyHasher, params: &crate::Params) {
    h.i32(params.width);
    encode_glue(h, &params.par_fillskip);
    encode_glue(h, &params.left_skip);
    encode_glue(h, &params.right_skip);
    h.i32(params.pretolerance);
    h.i32(params.tolerance);
    h.i32(params.line_penalty);
    h.i32(params.hyphen_penalty);
    h.i32(params.ex_hyphen_penalty);
    h.i32(params.adj_demerits);
    h.i32(params.double_hyphen_demerits);
    h.i32(params.final_hyphen_demerits);
    h.i32(params.emergency_stretch);
    h.i32(params.last_line_fit);
    h.bool(params.text_direction);
}

#[cfg(feature = "hyphen")]
fn encode_hyphenator(h: &mut KeyHasher, hyphenator: &crate::ParHyphenator) {
    let inner = &*hyphenator.inner;
    for language in 0..=u8::MAX {
        let patterns = inner.table.patterns(language);
        h.list(&patterns, |h, (letters, values)| {
            h.bytes(letters);
            h.bytes(values);
        });
        let exceptions = inner.table.exceptions(language);
        h.list(exceptions, |h, (word, positions)| {
            h.bytes(word);
            h.bytes(positions);
        });
        match inner.table.hyph_codes(language) {
            None => h.u8(0),
            Some(codes) => {
                h.u8(1);
                h.bytes(codes);
            }
        }
    }
    h.bytes(&inner.lccode);
    h.u8(inner.language);
    h.u8(inner.left);
    h.u8(inner.right);
    encode_node(h, &inner.hyphen);
    h.bool(inner.use_lua_hyphen_data);
    if inner.use_lua_hyphen_data {
        for data in inner.table.all_language_data() {
            h.i32(data.pre_hyphen_char);
            h.i32(data.post_hyphen_char);
            h.i32(data.pre_exhyphen_char);
            h.i32(data.post_exhyphen_char);
            h.i32(data.hyphenation_min);
            h.u64(data.hj_codes.len() as u64);
            for (&ch, &code) in &data.hj_codes {
                h.u32(ch);
                h.i32(code);
            }
        }
    }
    h.bool(inner.metrics.is_some());
    h.bool(inner.reshape.is_some());
}

/// The canonical digest of a complete owned paragraph layout input plus the
/// caller's hidden-context digest.
///
/// `context` must identify every semantic input not carried by [`ParJob`]:
/// the TFM metrics and reshaper behind a [`ParHyphenator`](crate::ParHyphenator)
/// (when present) and any engine/schema version or environment the host wants
/// in the key.  The paragraph's own nodes, parameters, shape, line state,
/// hyphenator tables, letter codes and hyphen glyph are hashed here.
#[must_use]
pub fn par_job_digest(job: &ParJob, context: Digest) -> Digest {
    let mut h = KeyHasher::new(PAR_JOB_DOMAIN);
    h.digest(context);
    h.list(&job.nodes, encode_node);
    encode_params(&mut h, &job.params);
    h.list(&job.shape_lines, |h, &(indent, width)| {
        h.i32(indent);
        h.i32(width);
    });
    h.i32(job.hang_after);
    h.i32(job.hang_indent);
    h.i32(job.looseness);
    h.i32(job.start_line);
    h.list(&job.initial_lr, |h, &kind| h.u8(dir_code(kind)));
    #[cfg(feature = "hyphen")]
    match &job.hyphenator {
        None => h.u8(0),
        Some(hyphenator) => {
            h.u8(1);
            encode_hyphenator(&mut h, hyphenator);
        }
    }
    #[cfg(not(feature = "hyphen"))]
    h.bool(job.hyphenator.is_none());
    h.finish()
}

/// A per-run bounded cache of pure paragraph layouts.
///
/// Every call keys a [`ParJob`] by [`par_job_digest`] and returns the exact
/// result of [`layout_paragraph`]: a warm hit clones the stored [`ParResult`],
/// a miss computes it and stores it, and a zero-capacity cache computes cold
/// on every call without storing anything.
#[derive(Debug)]
pub struct ParMemo {
    memo: Memo<ParResult>,
}

impl ParMemo {
    /// A cache holding at most `capacity` paragraph results; zero disables
    /// storage while still computing every layout.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            memo: Memo::new(capacity),
        }
    }

    /// Lay out `job`, reusing a cached result when its complete key matches.
    ///
    /// `context` is folded into the key as described by [`par_job_digest`].
    pub fn layout(&mut self, job: ParJob, context: Digest) -> ParResult {
        let key = par_job_digest(&job, context);
        self.memo.get_or_compute(key, || layout_paragraph(job))
    }

    /// Lay out a batch of jobs with one shared context digest, preserving
    /// input order and reusing cached results for repeated keys.
    pub fn layout_all(
        &mut self,
        jobs: impl IntoIterator<Item = ParJob>,
        context: Digest,
    ) -> Vec<ParResult> {
        jobs.into_iter()
            .map(|job| self.layout(job, context))
            .collect()
    }

    /// Snapshot of hit, miss, eviction, insertion and occupancy counters.
    #[must_use]
    pub fn stats(&self) -> MemoStats {
        self.memo.stats()
    }

    /// Number of cached paragraph results.
    #[must_use]
    pub fn len(&self) -> usize {
        self.memo.len()
    }

    /// Whether the cache stores no results.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.memo.is_empty()
    }

    /// Configured entry bound.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.memo.capacity()
    }

    /// Drop every cached result while keeping lifetime counters.
    pub fn clear(&mut self) {
        self.memo.clear();
    }
}
