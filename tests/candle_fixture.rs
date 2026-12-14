//! The recorded Candle fixture must contain what the snapshot note
//! (docs/research/candle-snapshot-2026-11-25.md) describes, because most of
//! the Candle tests run against it. If re-recording changes one of these
//! facts, update the note and this test together.

use std::collections::BTreeSet;
use std::path::Path;

use contribution_impact_ranking::fixtures::Fixture;
use contribution_impact_ranking::model::{Change, ItemKind, ItemRef};

/// Every issue and pull request the snapshot note refers to: the items
/// gathered by hand, issue #3515 with its three fixes, Dependabot's #4036,
/// and closed issue #3582 with the three open pull requests that still say
/// they close it.
const SNAPSHOT: [u64; 56] = [
    344, 346, 1177, 1810, 2168, 2609, 2745, 2998, 3082, 3216, 3236, 3272, 3325, 3379, 3424, 3450,
    3458, 3466, 3482, 3515, 3520, 3521, 3526, 3576, 3582, 3610, 3612, 3613, 3624, 3646, 3664, 3665,
    3666, 3667, 3668, 3682, 3684, 3722, 3723, 3724, 3741, 3768, 3797, 3801, 3823, 3974, 3985, 4036,
    4059, 4060, 4079, 4082, 4110, 4113, 4137, 4160,
];

fn fixture() -> Fixture {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/huggingface-candle.json");
    Fixture::load(&path).unwrap()
}

fn change(fixture: &Fixture, number: u64) -> &Change {
    fixture
        .item(number)
        .unwrap_or_else(|| panic!("#{number} missing"))
        .change
        .as_ref()
        .unwrap_or_else(|| panic!("#{number} is not a change"))
}

fn paths(change: &Change) -> BTreeSet<&str> {
    change.files.iter().map(|f| f.path.as_str()).collect()
}

#[test]
fn contains_every_item_in_the_snapshot_note() {
    let fixture = fixture();
    assert_eq!(fixture.repository, "huggingface/candle");
    let numbers: Vec<u64> = fixture.items.iter().map(|i| i.number).collect();
    assert_eq!(numbers, SNAPSHOT);
    let issues: Vec<u64> = fixture
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Issue)
        .map(|i| i.number)
        .collect();
    assert_eq!(
        issues,
        [344, 346, 1177, 1810, 2168, 2609, 3272, 3515, 3582, 3985]
    );
}

#[test]
fn stack_3668_contains_most_commits_of_its_bases() {
    let fixture = fixture();
    let head = change(&fixture, 3668);
    assert_eq!((head.commits.len(), head.files.len()), (26, 18));
    assert_eq!((head.additions, head.deletions), (2770, 28));
    let in_head: BTreeSet<&str> = head.commits.iter().map(|c| c.sha.as_str()).collect();
    // Each tuple is (base, its number of commits, how many of those #3668
    // also contains). The partial matches are why stack detection also
    // compares patch IDs.
    for (base, total, shared) in [(3664, 4, 4), (3665, 2, 2), (3666, 5, 4), (3667, 10, 8)] {
        let commits = &change(&fixture, base).commits;
        let found = commits
            .iter()
            .filter(|c| in_head.contains(c.sha.as_str()))
            .count();
        assert_eq!((commits.len(), found), (total, shared), "#{base}");
    }
}

#[test]
fn conv_transpose1d_pair_touches_the_same_files_and_closes_the_same_issue() {
    let fixture = fixture();
    let (a, b) = (change(&fixture, 4079), change(&fixture, 4082));
    let shared: Vec<&str> = paths(a).intersection(&paths(b)).copied().collect();
    assert_eq!(
        shared,
        [
            "candle-core/src/backprop.rs",
            "candle-core/src/cpu_backend/mod.rs",
            "candle-core/tests/conv_tests.rs",
        ]
    );
    let issue = ItemRef {
        repo: "huggingface/candle".into(),
        number: 4064,
    };
    assert_eq!(
        (&a.closes[..], &b.closes[..]),
        (&[issue.clone()][..], &[issue][..])
    );
}

#[test]
fn fused_backward_prs_and_backend_prs_both_edit_ops_rs() {
    let fixture = fixture();
    let editing: Vec<u64> = fixture
        .items
        .iter()
        .filter(|i| {
            i.change
                .as_ref()
                .is_some_and(|c| paths(c).contains("candle-nn/src/ops.rs"))
        })
        .map(|i| i.number)
        .collect();
    // The five pull requests of the snapshot note's fused-backward cluster
    // (3526, 3613, 3724, 3823, 4059) and the gelu op (4060), plus backend
    // and pinned-memory pull requests that edit other parts of ops.rs.
    // Overlap by file can't tell them apart; comparing the functions and
    // types they change can.
    assert_eq!(
        editing,
        [
            3216, 3379, 3424, 3526, 3613, 3724, 3801, 3823, 3974, 4059, 4060, 4110
        ]
    );
}

#[test]
fn quantized_prs_overlap_in_three_files() {
    let fixture = fixture();
    let shared: Vec<&str> = paths(change(&fixture, 3723))
        .intersection(&paths(change(&fixture, 3667)))
        .copied()
        .collect();
    assert_eq!(
        shared,
        [
            "candle-core/src/quantized/mod.rs",
            "candle-core/src/quantized/neon.rs",
            "candle-core/src/utils.rs",
        ]
    );
    assert!(paths(change(&fixture, 3664)).contains("candle-core/src/utils.rs"));
}

#[test]
fn qwen3_embedding_edits_gemma4() {
    let fixture = fixture();
    let gemma4: Vec<&str> = paths(change(&fixture, 3458))
        .into_iter()
        .filter(|p| p.contains("/gemma4/"))
        .collect();
    assert_eq!(gemma4.len(), 6, "{gemma4:?}");
}

#[test]
fn votes_match_the_snapshot() {
    let fixture = fixture();
    for (number, votes) in [
        (346, 60),
        (344, 37),
        (1810, 35),
        (1177, 9),
        (2609, 8),
        (2745, 16),
        (2998, 3),
        (3082, 3),
        (3216, 3),
        (3379, 2),
    ] {
        assert_eq!(fixture.item(number).unwrap().thumbs_up, votes, "#{number}");
    }
}

#[test]
fn capped_commit_lists_are_marked() {
    let fixture = fixture();
    let vulkan = change(&fixture, 4110);
    assert_eq!((vulkan.commits.len(), vulkan.commit_count), (250, 287));
    assert!(vulkan.is_truncated());
    let truncated: Vec<u64> = fixture
        .items
        .iter()
        .filter(|i| i.change.as_ref().is_some_and(Change::is_truncated))
        .map(|i| i.number)
        .collect();
    assert_eq!(truncated, [4110]);
}
