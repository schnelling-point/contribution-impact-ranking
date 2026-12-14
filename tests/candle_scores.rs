//! Scores on the recorded Candle fixtures: each pull request's own votes
//! and those it inherits from the issues it fixes, its effective size, and
//! its risk tier. The expected tiers cover every pull request in the
//! fixture. Some of the vote counts also appear in the snapshot note's
//! tables; if they change, update
//! docs/research/candle-snapshot-2026-11-25.md and this test together.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use contribution_impact_ranking::classify::Classifier;
use contribution_impact_ranking::config::Config;
use contribution_impact_ranking::fixes::Finder;
use contribution_impact_ranking::fixes::How;
use contribution_impact_ranking::fixtures::{Fixture, GitFixture};
use contribution_impact_ranking::model::{Item, ItemKind};
use contribution_impact_ranking::repo::Tree;
use contribution_impact_ranking::scores::{
    self, OwnLines, Reason, Risk, Scorer, Size, Tier, Votes,
};
use contribution_impact_ranking::workgraph::{self, Stack};

struct Scored {
    votes: Votes,
    size: Size,
    own: OwnLines,
    risk: Risk,
}

fn score_all() -> BTreeMap<u64, Scored> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let config = Config::load(&root.join("targets/huggingface-candle.toml")).unwrap();
    let listing =
        std::fs::read_to_string(root.join("tests/fixtures/huggingface-candle-tree.txt")).unwrap();
    let tree = Tree::from_files(listing.lines().filter(|line| !line.starts_with('#')));
    let classifier = Classifier::new(&config, tree).unwrap();
    let scorer = Scorer::new(&config).unwrap();
    let items = Fixture::load(&root.join("tests/fixtures/huggingface-candle.json")).unwrap();
    let git = GitFixture::load(&root.join("tests/fixtures/huggingface-candle-git.json")).unwrap();
    let stacks = workgraph::stacks(&git.facts);
    let stacks: HashMap<u64, &Stack> = stacks.iter().map(|s| (s.number, s)).collect();
    let issues: HashMap<u64, &Item> = items
        .items
        .iter()
        .filter(|item| item.kind == ItemKind::Issue)
        .map(|item| (item.number, item))
        .collect();
    let finder = Finder::new("huggingface/candle");
    items
        .items
        .iter()
        .filter(|item| item.kind == ItemKind::Change)
        .map(|item| {
            let facts = git.facts.iter().find(|f| f.number == item.number);
            let classification = classifier.classify_with(item, facts);
            let own = OwnLines::of(item, stacks.get(&item.number).copied());
            let fixes = finder.fixes(item, |n| issues.contains_key(&n));
            let votes = scores::votes(item, &fixes, |r| {
                (r.repo == "huggingface/candle")
                    .then(|| issues.get(&r.number).copied())
                    .flatten()
            });
            let scored = Scored {
                size: scorer.size(&own),
                risk: scorer.risk(&classifier, &own, &classification, facts),
                votes,
                own,
            };
            (item.number, scored)
        })
        .collect()
}

use Tier::{High, Low, Medium};

/// Every pull request in the fixture, with its own votes, the votes it
/// inherits from the issues it fixes, and its risk tier.
const EXPECTED: &[(u64, u64, u64, Tier)] = &[
    (2745, 16, 0, High),
    (2998, 3, 0, Medium),
    (3082, 3, 0, Medium),
    (3216, 3, 0, High),
    (3236, 1, 0, Low),
    (3325, 0, 0, Medium),
    (3379, 2, 37, High),
    (3424, 0, 0, High),
    (3450, 0, 0, Medium),
    (3458, 0, 0, Medium),
    (3466, 0, 0, Medium),
    (3482, 0, 0, Medium),
    (3520, 0, 0, Low),
    (3521, 0, 0, Medium),
    (3526, 0, 0, Medium),
    (3576, 0, 0, Low),
    (3610, 0, 0, Low),
    (3612, 0, 0, Medium),
    (3613, 0, 0, Medium),
    (3624, 0, 0, Medium),
    (3646, 0, 0, Low),
    (3664, 0, 0, Medium),
    (3665, 0, 0, Medium),
    (3666, 0, 0, Low),
    (3667, 0, 0, Medium),
    (3668, 0, 0, Medium),
    (3682, 1, 0, Medium),
    (3684, 0, 0, Medium),
    (3722, 0, 0, Medium),
    (3723, 0, 0, Medium),
    (3724, 0, 0, Medium),
    (3741, 0, 0, Medium),
    (3768, 0, 0, Medium),
    (3797, 0, 0, Medium),
    (3801, 0, 0, High),
    (3823, 0, 0, Medium),
    (3974, 0, 0, High),
    (4036, 0, 0, Low),
    (4059, 0, 0, Medium),
    (4060, 0, 0, Medium),
    (4079, 0, 0, Medium),
    (4082, 0, 0, Medium),
    (4110, 0, 36, High),
    (4113, 0, 0, Medium),
    (4137, 0, 0, Low),
    (4160, 0, 0, High),
];

#[test]
fn every_fixture_pull_request_has_votes_and_a_tier() {
    let scored = score_all();
    let found: Vec<(u64, u64, u64, Tier)> = scored
        .iter()
        .map(|(&n, s)| (n, s.votes.own, s.votes.inherited(), s.risk.tier))
        .collect();
    assert_eq!(found, EXPECTED);
}

#[test]
fn votes_flow_from_the_issues_a_body_or_title_says_are_fixed() {
    let scored = score_all();
    let through = |n: u64| -> Vec<(u64, Option<u64>, How)> {
        scored[&n]
            .votes
            .through
            .iter()
            .map(|i| (i.issue.number, i.votes, i.how))
            .collect()
    };
    // The body says "enabling portable GPU compute ... and fixes (#344)",
    // which GitHub doesn't link as a closing reference.
    assert_eq!(through(3379), [(344, Some(37), How::Body)]);
    // The body lists them under "## Related issues fixed with this PR".
    assert_eq!(
        through(4110),
        [
            (1810, Some(35), How::Body),
            (3272, Some(0), How::Body),
            (3985, Some(1), How::Body),
        ]
    );
    assert_eq!(through(3526), [(2168, Some(0), How::Title)]);
    // Both close #4064, which the fixture doesn't contain, so its votes
    // are unknown.
    for n in [4079, 4082] {
        assert_eq!(through(n), [(4064, None, How::Closes)]);
    }
    // "This was raised in #2168, #2977, and #3011" has no fixing word, so
    // it links no issue.
    assert!(through(4059).is_empty());
}

#[test]
fn each_risk_tier_records_its_reasons() {
    let scored = score_all();
    let risk = |n: u64| &scored[&n].risk;
    // These new backends change device dispatch (device.rs and storage.rs),
    // which the config marks careful.
    for n in [3379, 3424, 3801, 3974] {
        assert_eq!(
            risk(n).reasons,
            [Reason::Careful(vec![
                "candle-core/src/device.rs".into(),
                "candle-core/src/storage.rs".into(),
            ])],
            "#{n}"
        );
    }
    // The conv_transpose1d backward arm changes careful backprop.rs, but is
    // small and tested, so its tier is lowered from high to medium.
    for n in [4079, 4082] {
        let r = risk(n);
        assert!(r.lowered && r.tests && r.shared_source <= 50.0, "#{n}");
        assert_eq!(
            r.reasons,
            [Reason::Careful(vec!["candle-core/src/backprop.rs".into()])]
        );
    }
    assert_eq!(
        risk(4137).reasons,
        [Reason::OnlyTypes(vec!["infra".into()])]
    );
    assert_eq!(risk(3666).reasons, [Reason::Contained]);
    // Moving the Gemma models into one module edits each model it moves.
    assert_eq!(risk(3325).reasons, [Reason::Several(4)]);
    // The Gemma 4 edits are two edited end points: the model and its
    // example.
    assert_eq!(risk(3458).reasons, [Reason::Several(2)]);
    assert_eq!(risk(3458).shared_source, 0.0);
    // #3664 edits shared source and a backend, an end point that other code
    // runs on.
    assert_eq!(
        risk(3664).reasons,
        [Reason::SharedSource, Reason::RunsOn("backends".into())]
    );
    // DeepSeek V3 adds kernels to every backend.
    assert!(risk(2745).reasons.contains(&Reason::Wide {
        kind: "backends".into(),
        edited: 3,
        of: 3
    }));
}

#[test]
fn a_stack_head_is_sized_by_its_own_commits() {
    let scored = score_all();
    let head = &scored[&3668];
    assert!(head.own.own_commits);
    // Its own commits change +293 -139: 245 lines of source and 187 of
    // examples. Counting each file at most as much as the diff changes it
    // gives 228 and 183.
    assert_eq!(
        head.size.classes,
        BTreeMap::from([("examples", (183, 0.5)), (scores::SOURCE, (228, 1.0))])
    );
    assert_eq!(head.size.effective, 228.0 + 183.0 * 0.5);
    // A pull request that isn't stacked is sized by its whole diff, with
    // test lines weighted at a quarter.
    let base = &scored[&3667];
    assert!(!base.own.own_commits);
    assert_eq!(base.size.classes["tests"], (15, 0.25));
}
