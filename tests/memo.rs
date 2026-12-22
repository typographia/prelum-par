//! Digest-keyed paragraph memoisation: warm/cold parity, key completeness,
//! bounded LRU behaviour, disabled-cache parity and hyphenator key fields.

use prelum_box::{
    Dimensions, DirKind, Glue, HList, Ins, LeaderKind, MathNode, Node, Order, Rule, Scaled, Sign,
    VList,
};
use prelum_input::Digest;
use prelum_par::{layout_paragraph, par_job_digest, ParJob, ParMemo, Params, Shape};

const PT: Scaled = 65_536;

fn word(points: i64, ch: u8) -> Node {
    Node::glyph(
        0,
        u32::from(ch),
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

fn context() -> Digest {
    Digest::of(b"prelum-par-test:fonts-v1")
}

fn base_job() -> ParJob {
    let lines = [(0, 90 * PT), (PT, 80 * PT)];
    let shape = Shape {
        lines: &lines,
        hang_after: 2,
        hang_indent: 3 * PT,
    };
    ParJob::new(
        vec![
            word(20, b'a'),
            glue(10, 0, 0),
            word(25, b'b'),
            glue(10, 0, 0),
            word(15, b'c'),
        ],
        params(100),
        shape,
    )
    .with_looseness(1)
    .with_start_line(2)
    .with_initial_lr(vec![DirKind::BeginL])
}

fn variant_job(points: i64, ch: u8) -> ParJob {
    let list = vec![
        word(points, ch),
        glue(8, 4, 2),
        word(points + 5, b'x'),
        glue(8, 4, 2),
        word(points + 1, b'y'),
    ];
    let mut p = params(points + 70);
    p.pretolerance = 150;
    p.tolerance = 350;
    p.text_direction = ch % 2 == 0;
    let points = points as i32;
    let lines = vec![(PT, (points + 30) * PT), (0, (points + 50) * PT)];
    ParJob::new(
        list,
        p,
        Shape {
            lines: &lines,
            hang_after: -1,
            hang_indent: 2 * PT,
        },
    )
    .with_looseness(if ch % 2 == 0 { 1 } else { -1 })
    .with_start_line(1 + i32::from(ch % 3))
}

#[test]
fn cache_hit_matches_cold_layout_and_stats() {
    let job = base_job();
    let ctx = context();
    let cold = layout_paragraph(job.clone());
    let mut cache = ParMemo::new(4);
    let first = cache.layout(job.clone(), ctx);
    assert_eq!(first, cold);
    let stats = cache.stats();
    assert_eq!(
        (
            stats.hits,
            stats.misses,
            stats.evictions,
            stats.insertions,
            stats.len,
            stats.capacity
        ),
        (0, 1, 0, 1, 1, 4)
    );
    assert_eq!(stats.hit_rate(), 0.0);

    let second = cache.layout(job, ctx);
    assert_eq!(second, cold, "warm hit must be byte-identical to cold");
    let stats = cache.stats();
    assert_eq!(
        (
            stats.hits,
            stats.misses,
            stats.evictions,
            stats.insertions,
            stats.len,
            stats.capacity
        ),
        (1, 1, 0, 1, 1, 4)
    );
    assert_eq!(stats.hit_rate(), 0.5);
}

#[test]
fn disabled_cache_recomputes_cold_without_storing() {
    let job = base_job();
    let ctx = context();
    let cold = layout_paragraph(job.clone());
    let mut cache = ParMemo::new(0);
    for _ in 0..3 {
        assert_eq!(cache.layout(job.clone(), ctx), cold);
    }
    let stats = cache.stats();
    assert_eq!(
        (
            stats.hits,
            stats.misses,
            stats.evictions,
            stats.insertions,
            stats.len,
            stats.capacity
        ),
        (0, 3, 0, 0, 0, 0)
    );
    assert!(cache.is_empty());
    assert_eq!(cache.capacity(), 0);
}

#[test]
fn edited_input_misses_and_matches_cold() {
    let base = base_job();
    let ctx = context();
    let mut cache = ParMemo::new(4);
    let first = cache.layout(base.clone(), ctx);
    assert_eq!(first, layout_paragraph(base.clone()));

    let mut edited = base;
    edited.nodes[0] = word(21, b'a');
    let cold = layout_paragraph(edited.clone());
    let warm = cache.layout(edited, ctx);
    assert_eq!(warm, cold);
    let stats = cache.stats();
    assert_eq!(
        (stats.hits, stats.misses, stats.evictions, stats.len),
        (0, 2, 0, 2)
    );
}

type JobEdit = Box<dyn FnOnce(&mut ParJob)>;

fn assert_edit(
    base: &ParJob,
    ctx: Digest,
    base_key: Digest,
    label: &str,
    edit: impl FnOnce(&mut ParJob),
) {
    let mut job = base.clone();
    edit(&mut job);
    let key = par_job_digest(&job, ctx);
    assert_ne!(key, base_key, "{label} must change the layout key");
    assert_eq!(key, par_job_digest(&job, ctx));
}

#[test]
fn every_semantic_job_field_changes_the_key() {
    let base = base_job();
    let ctx = context();
    let base_key = par_job_digest(&base, ctx);
    assert_eq!(
        base_key,
        par_job_digest(&base, ctx),
        "digest is deterministic"
    );
    assert_ne!(
        base_key,
        par_job_digest(&base, Digest::of(b"other-context"))
    );

    let checks: Vec<(&str, JobEdit)> = vec![
        (
            "nodes",
            Box::new(|job: &mut ParJob| job.nodes[0] = word(21, b'a')),
        ),
        (
            "node char",
            Box::new(|job: &mut ParJob| job.nodes[0] = word(20, b'z')),
        ),
        (
            "extra node",
            Box::new(|job: &mut ParJob| job.nodes.push(Node::Tag(7))),
        ),
        (
            "params.width",
            Box::new(|job: &mut ParJob| job.params.width += 1),
        ),
        (
            "params.par_fillskip width",
            Box::new(|job: &mut ParJob| job.params.par_fillskip.width += 1),
        ),
        (
            "params.par_fillskip order",
            Box::new(|job: &mut ParJob| {
                job.params.par_fillskip = job.params.par_fillskip.with_stretch_order(Order::Fill);
            }),
        ),
        (
            "params.left_skip",
            Box::new(|job: &mut ParJob| job.params.left_skip = Glue::new(PT, 0, 0)),
        ),
        (
            "params.right_skip",
            Box::new(|job: &mut ParJob| job.params.right_skip = Glue::new(0, 0, PT)),
        ),
        (
            "params.left_skip name",
            Box::new(|job: &mut ParJob| {
                job.params.left_skip = Glue::new(PT, 0, 0).named(b"leftskip");
            }),
        ),
        (
            "params.pretolerance",
            Box::new(|job: &mut ParJob| job.params.pretolerance += 1),
        ),
        (
            "params.tolerance",
            Box::new(|job: &mut ParJob| job.params.tolerance += 1),
        ),
        (
            "params.line_penalty",
            Box::new(|job: &mut ParJob| job.params.line_penalty += 1),
        ),
        (
            "params.hyphen_penalty",
            Box::new(|job: &mut ParJob| job.params.hyphen_penalty += 1),
        ),
        (
            "params.ex_hyphen_penalty",
            Box::new(|job: &mut ParJob| job.params.ex_hyphen_penalty += 1),
        ),
        (
            "params.adj_demerits",
            Box::new(|job: &mut ParJob| job.params.adj_demerits += 1),
        ),
        (
            "params.double_hyphen_demerits",
            Box::new(|job: &mut ParJob| job.params.double_hyphen_demerits += 1),
        ),
        (
            "params.final_hyphen_demerits",
            Box::new(|job: &mut ParJob| job.params.final_hyphen_demerits += 1),
        ),
        (
            "params.emergency_stretch",
            Box::new(|job: &mut ParJob| job.params.emergency_stretch += 1),
        ),
        (
            "params.last_line_fit",
            Box::new(|job: &mut ParJob| job.params.last_line_fit += 1),
        ),
        (
            "params.text_direction",
            Box::new(|job: &mut ParJob| {
                job.params.text_direction = !job.params.text_direction;
            }),
        ),
        (
            "shape_lines indent",
            Box::new(|job: &mut ParJob| job.shape_lines[0].0 += 1),
        ),
        (
            "shape_lines width",
            Box::new(|job: &mut ParJob| job.shape_lines[1].1 += 1),
        ),
        (
            "shape_lines length",
            Box::new(|job: &mut ParJob| {
                job.shape_lines.pop();
            }),
        ),
        (
            "hang_after",
            Box::new(|job: &mut ParJob| job.hang_after += 1),
        ),
        (
            "hang_indent",
            Box::new(|job: &mut ParJob| job.hang_indent += 1),
        ),
        ("looseness", Box::new(|job: &mut ParJob| job.looseness += 1)),
        (
            "start_line",
            Box::new(|job: &mut ParJob| job.start_line += 1),
        ),
        (
            "initial_lr",
            Box::new(|job: &mut ParJob| {
                job.initial_lr = vec![DirKind::BeginR, DirKind::EndL];
            }),
        ),
    ];
    for (label, edit) in checks {
        assert_edit(&base, ctx, base_key, label, edit);
    }
}

fn node_job(node: Node) -> ParJob {
    let mut job = base_job();
    job.nodes = vec![node];
    job
}

fn assert_nodes_differ(label: &str, a: Node, b: Node) {
    let ctx = context();
    let ka = par_job_digest(&node_job(a), ctx);
    let kb = par_job_digest(&node_job(b), ctx);
    assert_ne!(ka, kb, "{label} must be part of the node digest");
}

#[test]
fn node_digest_covers_every_semantic_field() {
    let dims = Dimensions::new(1, 2, 3);
    assert_nodes_differ(
        "glyph font",
        Node::glyph(0, 1, dims),
        Node::glyph(1, 1, dims),
    );
    assert_nodes_differ("glyph ch", Node::glyph(0, 1, dims), Node::glyph(0, 2, dims));
    assert_nodes_differ(
        "glyph dims",
        Node::glyph(0, 1, dims),
        Node::glyph(0, 1, Dimensions::new(1, 2, 4)),
    );
    assert_nodes_differ(
        "ligature components",
        Node::ligature(0, 1, dims, vec![1, 2], 0),
        Node::ligature(0, 1, dims, vec![1, 3], 0),
    );
    assert_nodes_differ(
        "ligature boundaries",
        Node::ligature(0, 1, dims, vec![1, 2], 0),
        Node::ligature(0, 1, dims, vec![1, 2], 1),
    );
    let glyph = prelum_box::ShapedGlyph {
        glyph: 4,
        advance: 10,
        x_offset: 1,
        y_offset: 2,
        cluster: 0,
    };
    assert_nodes_differ(
        "word glyph advance",
        Node::word(0, vec![1], vec![glyph], dims, false),
        Node::word(
            0,
            vec![1],
            vec![prelum_box::ShapedGlyph {
                advance: 11,
                ..glyph
            }],
            dims,
            false,
        ),
    );
    assert_nodes_differ(
        "word rtl",
        Node::word(0, vec![1], vec![glyph], dims, false),
        Node::word(0, vec![1], vec![glyph], dims, true),
    );
    assert_nodes_differ(
        "glue width",
        Node::glue(Glue::new(1, 0, 0)),
        Node::glue(Glue::new(2, 0, 0)),
    );
    assert_nodes_differ(
        "glue stretch order",
        Node::glue(Glue::new(1, 2, 3).with_stretch_order(Order::Fil)),
        Node::glue(Glue::new(1, 2, 3).with_stretch_order(Order::Fill)),
    );
    assert_nodes_differ(
        "glue name",
        Node::glue(Glue::new(1, 2, 3)),
        Node::glue(Glue::new(1, 2, 3).named(b"leftskip")),
    );
    assert_nodes_differ("kern", Node::kern(1), Node::kern(2));
    assert_nodes_differ("penalty", Node::penalty(1), Node::penalty(2));
    assert_nodes_differ(
        "discretionary pre",
        Node::disc(vec![Node::kern(1)], Vec::new(), Vec::new()),
        Node::disc(vec![Node::kern(2)], Vec::new(), Vec::new()),
    );
    assert_nodes_differ(
        "discretionary post",
        Node::disc(Vec::new(), vec![Node::kern(1)], Vec::new()),
        Node::disc(Vec::new(), vec![Node::kern(2)], Vec::new()),
    );
    assert_nodes_differ(
        "discretionary replace",
        Node::disc(Vec::new(), Vec::new(), vec![Node::kern(1)]),
        Node::disc(Vec::new(), Vec::new(), vec![Node::kern(2)]),
    );
    assert_nodes_differ(
        "insertion height",
        Node::ins(Ins::new(0, Vec::new(), 1, Glue::default(), 0, 0)),
        Node::ins(Ins::new(0, Vec::new(), 2, Glue::default(), 0, 0)),
    );
    assert_nodes_differ(
        "insertion split depth",
        Node::ins(Ins::new(0, Vec::new(), 1, Glue::default(), 0, 0)),
        Node::ins(Ins::new(0, Vec::new(), 1, Glue::default(), 1, 0)),
    );
    assert_nodes_differ(
        "leaders kind",
        Node::leaders(LeaderKind::Normal, Glue::new(1, 0, 0), Node::kern(0)),
        Node::leaders(LeaderKind::Centered, Glue::new(1, 0, 0), Node::kern(0)),
    );
    assert_nodes_differ(
        "leaders leader",
        Node::leaders(LeaderKind::Normal, Glue::new(1, 0, 0), Node::kern(1)),
        Node::leaders(LeaderKind::Normal, Glue::new(1, 0, 0), Node::kern(2)),
    );
    assert_nodes_differ(
        "adjust",
        Node::Adjust(vec![Node::kern(1)]),
        Node::Adjust(vec![Node::kern(2)]),
    );
    assert_nodes_differ("special", Node::special(vec![1]), Node::special(vec![2]));
    assert_nodes_differ(
        "math before",
        Node::Math(MathNode {
            before: false,
            width: 1,
        }),
        Node::Math(MathNode {
            before: true,
            width: 1,
        }),
    );
    assert_nodes_differ(
        "math width",
        Node::Math(MathNode {
            before: false,
            width: 1,
        }),
        Node::Math(MathNode {
            before: false,
            width: 2,
        }),
    );
    assert_nodes_differ("dir", Node::Dir(DirKind::BeginL), Node::Dir(DirKind::EndL));
    assert_nodes_differ("tag", Node::Tag(1), Node::Tag(2));
    assert_nodes_differ("variant", Node::Tag(1), Node::Kern(1));
    assert_nodes_differ(
        "rule dims",
        Node::Rule(Rule::new(1, 2, 3)),
        Node::Rule(Rule::new(1, 2, 4)),
    );
    let mut hlist = HList::default();
    hlist.list.push(Node::kern(1));
    hlist.dims = dims;
    hlist.shift = 5;
    let mut hlist_changed = hlist.clone();
    hlist_changed.list.push(Node::kern(2));
    assert_nodes_differ(
        "hlist list",
        Node::HList(hlist.clone()),
        Node::HList(hlist_changed),
    );
    let mut hlist_shift = hlist.clone();
    hlist_shift.shift = 6;
    assert_nodes_differ(
        "hlist shift",
        Node::HList(hlist.clone()),
        Node::HList(hlist_shift),
    );
    let mut hlist_setting = hlist.clone();
    hlist_setting.setting = prelum_box::GlueSetting {
        sign: Sign::Stretching,
        order: Order::Normal,
        ratio: prelum_box::Ratio::new(1, 2),
    };
    assert_nodes_differ(
        "hlist setting",
        Node::HList(hlist.clone()),
        Node::HList(hlist_setting),
    );
    let mut vlist = VList::default();
    vlist.list.push(Node::kern(1));
    assert_nodes_differ("hlist vs vlist", Node::HList(hlist), Node::VList(vlist));
}

#[test]
fn eviction_is_deterministic_lru() {
    let ctx = context();
    let a = variant_job(20, b'a');
    let b = variant_job(35, b'b');
    let c = variant_job(50, b'c');
    let cold_a = layout_paragraph(a.clone());
    let cold_b = layout_paragraph(b.clone());
    let cold_c = layout_paragraph(c.clone());
    let mut cache = ParMemo::new(2);

    assert_eq!(cache.layout(a.clone(), ctx), cold_a);
    assert_eq!(cache.layout(b.clone(), ctx), cold_b);
    assert_eq!(cache.layout(a.clone(), ctx), cold_a);
    let mid = cache.stats();
    assert_eq!((mid.hits, mid.misses, mid.evictions, mid.len), (1, 2, 0, 2));
    assert_eq!(cache.layout(c.clone(), ctx), cold_c);
    let after_c = cache.stats();
    assert_eq!(
        (after_c.hits, after_c.misses, after_c.evictions, after_c.len),
        (1, 3, 1, 2)
    );

    // B was evicted by C; inserting it evicts the least recently used A.
    assert_eq!(cache.layout(b.clone(), ctx), cold_b);
    let after_b = cache.stats();
    assert_eq!(
        (after_b.hits, after_b.misses, after_b.evictions, after_b.len),
        (1, 4, 2, 2)
    );
    assert_eq!(cache.layout(c, ctx), cold_c);
    let after_c_hit = cache.stats();
    assert_eq!(
        (after_c_hit.hits, after_c_hit.misses, after_c_hit.evictions),
        (2, 4, 2)
    );
    assert_eq!(cache.layout(a, ctx), cold_a);
    let end = cache.stats();
    assert_eq!((end.hits, end.misses, end.evictions, end.len), (2, 5, 3, 2));

    let mut second = ParMemo::new(2);
    for job in [
        variant_job(20, b'a'),
        variant_job(35, b'b'),
        variant_job(20, b'a'),
        variant_job(50, b'c'),
    ] {
        second.layout(job, ctx);
    }
    let s = second.stats();
    assert_eq!((s.hits, s.misses, s.evictions, s.len), (1, 3, 1, 2));
}

#[test]
fn warm_batch_matches_cold_and_repeats_hit() {
    let ctx = context();
    let jobs: Vec<ParJob> = (0..12)
        .map(|index| variant_job(15 + (index % 5) as i64 * 7, b'a' + (index % 26) as u8))
        .collect();
    let cold: Vec<_> = jobs.iter().cloned().map(layout_paragraph).collect();
    let mut cache = ParMemo::new(16);
    let first = cache.layout_all(jobs.clone(), ctx);
    assert_eq!(first, cold);
    let second = cache.layout_all(jobs.clone(), ctx);
    assert_eq!(second, cold, "warm pass must equal cold outputs");
    let stats = cache.stats();
    assert_eq!((stats.hits, stats.misses, stats.len), (12, 12, 12));
    assert_eq!(stats.hit_rate(), 0.5);

    let mut small = ParMemo::new(3);
    for pass in 0..3 {
        let results = small.layout_all(jobs.clone(), ctx);
        assert_eq!(results, cold, "pass {pass} with evictions");
    }
    let s = small.stats();
    assert_eq!((s.misses, s.len, s.capacity), (36, 3, 3));
    assert_eq!(s.evictions, 33);
}

#[test]
fn context_change_misses_and_same_context_hits() {
    let job = base_job();
    let one = Digest::of(b"context-one");
    let two = Digest::of(b"context-two");
    let mut cache = ParMemo::new(2);
    assert_eq!(
        cache.layout(job.clone(), one),
        layout_paragraph(job.clone())
    );
    assert_eq!(
        cache.layout(job.clone(), two),
        layout_paragraph(job.clone())
    );
    assert_eq!(cache.layout(job.clone(), one), layout_paragraph(job));
    let stats = cache.stats();
    assert_eq!(
        (stats.hits, stats.misses, stats.evictions, stats.len),
        (1, 2, 0, 2)
    );
}

#[test]
fn clear_keeps_counters_and_drops_entries() {
    let job = base_job();
    let ctx = context();
    let mut cache = ParMemo::new(2);
    cache.layout(job.clone(), ctx);
    cache.layout(job.clone(), ctx);
    cache.clear();
    assert!(cache.is_empty());
    let before = cache.stats();
    assert_eq!((before.hits, before.misses, before.len), (1, 1, 0));
    cache.layout(job, ctx);
    let after = cache.stats();
    assert_eq!((after.hits, after.misses, after.insertions), (1, 2, 2));
}

#[cfg(feature = "hyphen")]
mod hyphenated {
    use super::*;
    use prelum_font_tfm::Tfm;
    use prelum_hyphen::Hyphenation;
    use prelum_par::{FontMetrics, ParHyphenator, Reshape};
    use std::sync::Arc;

    struct NoMetrics;

    impl FontMetrics for NoMetrics {
        fn tfm(&self, _font: u16) -> Option<&Tfm> {
            None
        }

        fn hyphen_char(&self, _font: u16) -> Option<u32> {
            None
        }
    }

    struct NoReshape;

    impl Reshape for NoReshape {
        fn reshape(&self, _font: u16, _chars: &[u32]) -> Option<Node> {
            None
        }
    }

    fn table() -> Hyphenation {
        let mut table = Hyphenation::new();
        table
            .insert_pattern(0, b"aa", &[0, 1, 0])
            .expect("a pattern");
        table
    }

    fn letters() -> Vec<Node> {
        let mut list = vec![word(20, b'x'), glue(10, 0, 0)];
        for _ in 0..4 {
            list.push(word(30, b'a'));
        }
        list
    }

    fn snapshot(
        table: Hyphenation,
        lccode: [u8; 256],
        language: u8,
        left: u8,
        right: u8,
        hyphen: Node,
    ) -> ParHyphenator {
        ParHyphenator::new(table, lccode, language, left, right, hyphen)
    }

    fn hyphen_job(snapshot: ParHyphenator) -> ParJob {
        let mut p = params(100);
        p.pretolerance = -1;
        p.tolerance = 10_000;
        ParJob::new(letters(), p, Shape::default()).with_hyphenator(Some(snapshot))
    }

    #[test]
    fn hyphenator_state_is_part_of_the_digest() {
        let mut lccode = [0u8; 256];
        lccode[usize::from(b'a')] = b'a';
        let base_table = table();
        let base_ctx = context();
        let base = hyphen_job(snapshot(
            base_table.clone(),
            lccode,
            0,
            1,
            1,
            word(10, b'-'),
        ));
        let base_key = par_job_digest(&base, base_ctx);
        assert_eq!(base_key, par_job_digest(&base, base_ctx));

        let mut other_table = Hyphenation::new();
        other_table
            .insert_pattern(0, b"aaa", &[0, 1, 1, 0])
            .expect("a pattern");
        let mut other_lccode = lccode;
        other_lccode[usize::from(b'a')] = b'A';
        let mut hyph_codes_table = base_table.clone();
        hyph_codes_table.set_hyph_codes(0, lccode);
        let mut exception_table = base_table.clone();
        exception_table.insert_exception(0, b"aaaa", &[2]);

        let variants = [
            (
                "table",
                snapshot(other_table, lccode, 0, 1, 1, word(10, b'-')),
            ),
            (
                "lccode",
                snapshot(base_table.clone(), other_lccode, 0, 1, 1, word(10, b'-')),
            ),
            (
                "language",
                snapshot(base_table.clone(), lccode, 1, 1, 1, word(10, b'-')),
            ),
            (
                "left",
                snapshot(base_table.clone(), lccode, 0, 2, 1, word(10, b'-')),
            ),
            (
                "right",
                snapshot(base_table.clone(), lccode, 0, 1, 2, word(10, b'-')),
            ),
            (
                "hyphen glyph",
                snapshot(base_table.clone(), lccode, 0, 1, 1, word(11, b'-')),
            ),
            (
                "metrics presence",
                snapshot(base_table.clone(), lccode, 0, 1, 1, word(10, b'-'))
                    .with_metrics(Arc::new(NoMetrics)),
            ),
            (
                "reshape presence",
                snapshot(base_table.clone(), lccode, 0, 1, 1, word(10, b'-'))
                    .with_reshape(Arc::new(NoReshape)),
            ),
            (
                "saved hyph codes",
                snapshot(hyph_codes_table, lccode, 0, 1, 1, word(10, b'-')),
            ),
            (
                "exception",
                snapshot(exception_table, lccode, 0, 1, 1, word(10, b'-')),
            ),
        ];
        for (label, hyphenator) in variants {
            let job = base.clone().with_hyphenator(Some(hyphenator));
            let key = par_job_digest(&job, base_ctx);
            assert_ne!(key, base_key, "{label} must change the paragraph key");
        }
    }

    #[test]
    fn hyphenated_memo_hits_and_misses_match_cold() {
        let mut lccode = [0u8; 256];
        lccode[usize::from(b'a')] = b'a';
        let base_table = table();
        let job = hyphen_job(snapshot(
            base_table.clone(),
            lccode,
            0,
            1,
            1,
            word(10, b'-'),
        ));
        let ctx = context();
        let cold = layout_paragraph(job.clone());
        assert!(cold.lines.iter().any(|line| line.hyphenated));
        let mut cache = ParMemo::new(4);

        assert_eq!(cache.layout(job.clone(), ctx), cold);
        assert_eq!(cache.layout(job.clone(), ctx), cold);
        let s = cache.stats();
        assert_eq!((s.hits, s.misses, s.len), (1, 1, 1));

        let mut other_table = Hyphenation::new();
        other_table
            .insert_pattern(0, b"aaa", &[0, 1, 1, 0])
            .expect("a pattern");
        let changed =
            job.with_hyphenator(Some(snapshot(other_table, lccode, 0, 1, 1, word(10, b'-'))));
        let changed_cold = layout_paragraph(changed.clone());
        assert_eq!(cache.layout(changed, ctx), changed_cold);
        let s = cache.stats();
        assert_eq!((s.hits, s.misses, s.len), (1, 2, 2));
    }
}

#[test]
fn deterministic_edit_sequence_matches_cold_under_bounded_cache() {
    let ctx = context();
    let mut job = variant_job(30, b'a');
    let mut cache = ParMemo::new(3);
    let mut state = 0x9e37_79b9_u32;
    for step in 0..48 {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        match state % 5 {
            0 => job.nodes[0] = word(12 + i64::from((state >> 8) % 17), b'a' + (state % 26) as u8),
            1 => {
                job.params.width = (80 + (state % 40) as i32) * PT;
            }
            2 => job.looseness = i32::from((state % 3) as u8) - 1,
            3 => job.start_line = 1 + (state % 3) as i32,
            _ => job.params.text_direction = state & 1 == 0,
        }
        if step % 7 == 0 {
            let _ = cache.layout(variant_job(25, b'b'), ctx);
        }
        let cold = layout_paragraph(job.clone());
        let warm = cache.layout(job.clone(), ctx);
        assert_eq!(warm, cold, "step {step} warm must equal cold");
    }
    assert!(cache.stats().hits > 0, "repeated states should hit");
}
