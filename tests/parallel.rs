//! Owned paragraph snapshots: deterministic batch order and parallel parity.
//!
//! The same assertions run with the `rayon` feature off and on; the fixture
//! digest below is a literal shared by both builds, so a build with rayon
//! must agree with the feature-off byte-for-byte at the snapshot level.

use prelum_box::{Dimensions, DirKind, Glue, Node, Order, Scaled};
use prelum_par::{
    break_lines_with_lr_looseness, layout_paragraph, layout_paragraphs, layout_paragraphs_parallel,
    ParJob, ParResult, Params, Shape,
};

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

/// A deterministic, varied independent paragraph; every job has its own
/// node list, width, shape, looseness and direction state.
fn fixture_job(index: usize) -> ParJob {
    let mut list = Vec::new();
    let word_count = 12 + index % 9;
    for w in 0..word_count {
        if w > 0 {
            list.push(glue(0, 12, 3));
        }
        let width = 12 + ((index * 7 + w * 5) % 13) as i64;
        let ch = b'a' + ((index + w) % 26) as u8;
        list.push(word(width, ch));
        if w == word_count / 2 && index % 7 == 0 {
            list.push(Node::Tag(index as u32));
        }
    }
    if index % 4 == 0 {
        list.insert(0, Node::Dir(DirKind::BeginR));
        list.push(Node::Dir(DirKind::EndR));
    }

    let shape_lines: Vec<(Scaled, Scaled)> = if index % 3 == 0 {
        vec![
            (2 * PT, (55 + (index % 4) as i32 * 10) * PT),
            (PT, 110 * PT),
        ]
    } else {
        Vec::new()
    };
    let (hang_after, hang_indent) = if index % 3 == 1 { (2, 6 * PT) } else { (0, 0) };
    let shape = Shape {
        lines: &shape_lines,
        hang_after,
        hang_indent,
    };

    let mut p = params(120 + (index % 5) as i64 * 15);
    p.text_direction = index % 2 == 0;
    let looseness = match index % 7 {
        0 | 4 => 1,
        3 => -1,
        _ => 0,
    };
    let initial_lr = if index % 6 == 0 {
        vec![DirKind::BeginR]
    } else {
        Vec::new()
    };
    ParJob::new(list, p, shape)
        .with_looseness(looseness)
        .with_initial_lr(initial_lr)
}

fn baseline(job: &ParJob) -> ParResult {
    let shape = job.shape();
    let (lines, lr_stack) = break_lines_with_lr_looseness(
        &job.nodes,
        &job.params,
        shape,
        None,
        &job.initial_lr,
        job.looseness,
    );
    ParResult { lines, lr_stack }
}

fn fnv(mut hash: u64, value: i64) -> u64 {
    for byte in value.to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

fn kind_code(node: &Node) -> i64 {
    match node {
        Node::Glyph(_) => 1,
        Node::Glue(_) => 2,
        Node::Kern(_) => 3,
        Node::Penalty(_) => 4,
        Node::Discretionary(_) => 5,
        Node::Ligature(_) => 6,
        Node::Math(_) => 7,
        Node::Dir(_) => 8,
        Node::Tag(_) => 9,
        Node::Word(_) => 10,
        _ => 99,
    }
}

fn dir_code(kind: DirKind) -> i64 {
    match kind {
        DirKind::BeginL => 1,
        DirKind::EndL => 2,
        DirKind::BeginR => 3,
        DirKind::EndR => 4,
        DirKind::BeginM => 5,
        DirKind::EndM => 6,
    }
}

/// Canonical digest of the public line material, not of Rust's `Debug`
/// formatting, so the literal below is comparable between feature builds.
fn digest(results: &[ParResult]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325;
    hash = fnv(hash, results.len() as i64);
    for result in results {
        hash = fnv(hash, result.lines.len() as i64);
        for line in &result.lines {
            hash = fnv(hash, line.nodes.len() as i64);
            hash = fnv(hash, i64::from(line.badness));
            hash = fnv(hash, i64::from(line.overfull));
            hash = fnv(hash, i64::from(line.hyphenated));
            for node in &line.nodes {
                let dims = node.dims();
                hash = fnv(hash, kind_code(node));
                hash = fnv(hash, i64::from(dims.width));
                hash = fnv(hash, i64::from(dims.height));
                hash = fnv(hash, i64::from(dims.depth));
            }
        }
        hash = fnv(hash, result.lr_stack.len() as i64);
        for &kind in &result.lr_stack {
            hash = fnv(hash, dir_code(kind));
        }
    }
    hash
}

#[test]
fn snapshots_are_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ParJob>();
    assert_send_sync::<ParResult>();
    assert_send_sync::<prelum_par::ParHyphenator>();
}

#[test]
fn empty_and_small_batches_keep_their_order() {
    assert!(layout_paragraphs(Vec::new()).is_empty());
    assert!(layout_paragraphs_parallel(Vec::new()).is_empty());

    let one = fixture_job(0);
    let expected = layout_paragraph(one.clone());
    assert_eq!(layout_paragraphs(vec![one.clone()]), vec![expected.clone()]);
    assert_eq!(
        layout_paragraphs_parallel(vec![one.clone()]),
        vec![expected.clone()]
    );
    assert_eq!(baseline(&one), expected);

    let jobs: Vec<ParJob> = (1..5).map(fixture_job).collect();
    let sequential = layout_paragraphs(jobs.clone());
    let parallel = layout_paragraphs_parallel(jobs.clone());
    assert_eq!(parallel, sequential);
    let expected: Vec<ParResult> = jobs.iter().map(baseline).collect();
    assert_eq!(sequential, expected);
}

#[test]
fn parallel_batch_matches_sequential_and_borrowed_reference() {
    let jobs: Vec<ParJob> = (0..64).map(fixture_job).collect();
    let expected: Vec<ParResult> = jobs.iter().map(baseline).collect();
    let sequential = layout_paragraphs(jobs.clone());
    let parallel = layout_paragraphs_parallel(jobs.clone());
    assert_eq!(sequential, expected);
    assert_eq!(parallel, expected);
    for (index, job) in jobs.into_iter().enumerate() {
        assert_eq!(
            layout_paragraph(job),
            expected[index],
            "job {index} laid out in isolation"
        );
    }
}

#[test]
fn repeated_parallel_batches_are_ordered_and_repeatable() {
    let jobs: Vec<ParJob> = (0..48).map(fixture_job).collect();
    let first = layout_paragraphs_parallel(jobs.clone());
    let sequential = layout_paragraphs(jobs.clone());
    for repeat in 0..8 {
        let again = layout_paragraphs_parallel(jobs.clone());
        assert_eq!(again, first, "repeat {repeat}");
        assert_eq!(again, sequential, "repeat {repeat}");
    }
}

/// Shared by feature-off and feature-on builds: both must produce exactly
/// this digest over the 8-job fixture.
const FIXTURE_DIGEST: u64 = 6_102_961_892_931_532_546;

#[test]
fn snapshot_digest_is_identical_across_feature_builds() {
    let jobs: Vec<ParJob> = (0..8).map(fixture_job).collect();
    let results = layout_paragraphs_parallel(jobs.clone());
    assert_eq!(digest(&results), FIXTURE_DIGEST);
    assert_eq!(results, layout_paragraphs(jobs));
}

#[test]
fn serialized_jobs_keep_start_line_for_continued_paragraphs() {
    let mut p = params(100);
    p.right_skip = Glue::new(0, 100 * PT, 0);
    let list = vec![
        word(30, b'a'),
        glue(10, 100, 0),
        word(30, b'b'),
        glue(10, 100, 0),
        word(30, b'c'),
    ];
    let shape_lines = [(0, 40 * PT), (0, 150 * PT), (0, 150 * PT)];
    let shape = Shape {
        lines: &shape_lines,
        ..Shape::default()
    };
    let fresh = ParJob::new(list.clone(), p, shape);
    let continued = ParJob::new(list, p, shape).with_start_line(2);
    assert_eq!(layout_paragraph(fresh).lines.len(), 2);
    assert_eq!(layout_paragraph(continued).lines.len(), 1);
}

#[cfg(feature = "hyphen")]
mod hyphenated {
    use super::*;
    use prelum_font_tfm::Tfm;
    use prelum_hyphen::Hyphenation;
    use prelum_par::{FontMetrics, Hyphenator, ParHyphenator, Reshape};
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

    fn aaaa() -> Hyphenation {
        let mut table = Hyphenation::new();
        table
            .insert_pattern(0, b"aa", &[0, 1, 0])
            .expect("a pattern");
        table
    }

    fn aaaa_letters() -> Vec<Node> {
        (0..4).map(|_| word(30, b'a')).collect()
    }

    #[test]
    fn owned_hyphenator_accepts_thread_safe_metrics_and_reshape() {
        let table = Hyphenation::new();
        let snapshot = ParHyphenator::new(table, [0; 256], 0, 1, 1, word(10, b'-'))
            .with_metrics(Arc::new(NoMetrics))
            .with_reshape(Arc::new(NoReshape));
        let job =
            ParJob::new(vec![], params(100), Shape::default()).with_hyphenator(Some(snapshot));
        assert!(!job.layout().lines.is_empty());
    }

    #[test]
    fn hyphenated_snapshots_match_the_borrowed_breaker() {
        let table = aaaa();
        let mut lccode = [0u8; 256];
        lccode[usize::from(b'a')] = b'a';
        let hyphen = word(10, b'-');
        let snapshot = || ParHyphenator::new(table.clone(), lccode, 0, 1, 1, hyphen.clone());
        let mut list = vec![word(20, b'x'), glue(10, 0, 0)];
        list.extend(aaaa_letters());

        let jobs: Vec<ParJob> = (0..16)
            .map(|index| {
                let mut p = params(100);
                p.pretolerance = -1;
                p.tolerance = 10_000;
                let input = if index % 2 == 0 {
                    list.clone()
                } else {
                    // A narrow first line, still hyphenating the same word.
                    vec![word(10 + (index % 3) as i64 * 5, b'y'), glue(10, 0, 0)]
                        .into_iter()
                        .chain(aaaa_letters())
                        .collect()
                };
                ParJob::new(input, p, Shape::default())
                    .with_looseness(i32::from(index % 3 == 0))
                    .with_hyphenator(Some(snapshot()))
            })
            .collect();

        let borrowed = Hyphenator {
            table: &table,
            lccode: &lccode,
            language: 0,
            left: 1,
            right: 1,
            hyphen,
            use_lua_hyphen_data: false,
            metrics: None,
            reshape: None,
        };
        let expected: Vec<ParResult> = jobs
            .iter()
            .map(|job| {
                let shape = job.shape();
                let (lines, lr_stack) = break_lines_with_lr_looseness(
                    &job.nodes,
                    &job.params,
                    shape,
                    Some(&borrowed),
                    &job.initial_lr,
                    job.looseness,
                );
                ParResult { lines, lr_stack }
            })
            .collect();
        let sequential = layout_paragraphs(jobs.clone());
        let parallel = layout_paragraphs_parallel(jobs);
        assert_eq!(sequential, expected);
        assert_eq!(parallel, expected);
        assert!(
            parallel
                .iter()
                .any(|result| result.lines.iter().any(|line| line.hyphenated)),
            "the fixture must exercise hyphenation"
        );
    }
}
