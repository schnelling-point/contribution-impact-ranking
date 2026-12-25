//! Principle checks on the recorded Candle fixtures: each check fires on
//! exactly the pull requests that break it, and every format of the report
//! shows it with its evidence.

use std::collections::BTreeMap;
use std::path::Path;

use contribution_impact_ranking::checks::{Check, ClosedIssue, Edited, NAMES};
use contribution_impact_ranking::claims;
use contribution_impact_ranking::classify::Classifier;
use contribution_impact_ranking::config::Config;
use contribution_impact_ranking::fixes::How;
use contribution_impact_ranking::fixtures::{Fixture, GitFixture};
use contribution_impact_ranking::local::LocalFacts;
use contribution_impact_ranking::manifest::Landing;
use contribution_impact_ranking::model::Item;
use contribution_impact_ranking::repo::Tree;
use contribution_impact_ranking::report::{self, Inputs, Report};
use contribution_impact_ranking::scores::Scorer;
use contribution_impact_ranking::topics::Topics;
use contribution_impact_ranking::views::Views;

/// The report of every open pull request in the fixtures, and its views.
fn built() -> (Report, Views) {
    built_with(|_| {})
}

/// Like [`built`], but applies `change` to the fixture's items first.
fn built_with(change: impl FnOnce(&mut [Item])) -> (Report, Views) {
    built_from(change, |_| {})
}

/// Like [`built`], but applies `change` to the fixture's items and `edit`
/// to the facts read from git first.
fn built_from(
    change: impl FnOnce(&mut [Item]),
    edit: impl FnOnce(&mut GitFixture),
) -> (Report, Views) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let config = Config::load(&root.join("targets/huggingface-candle.toml")).unwrap();
    let listing =
        std::fs::read_to_string(root.join("tests/fixtures/huggingface-candle-tree.txt")).unwrap();
    let tree = Tree::from_files(listing.lines().filter(|line| !line.starts_with('#')));
    let classifier = Classifier::new(&config, tree).unwrap();
    let scorer = Scorer::new(&config).unwrap();
    let topics = Topics::new(&config, &classifier).unwrap();
    let mut items = Fixture::load(&root.join("tests/fixtures/huggingface-candle.json")).unwrap();
    change(&mut items.items);
    let mut git =
        GitFixture::load(&root.join("tests/fixtures/huggingface-candle-git.json")).unwrap();
    edit(&mut git);
    let gathered = LocalFacts {
        facts: git.facts,
        merges_into: git.merges_into,
        conflicts: git.conflicts,
        landings: git.landings,
        ..Default::default()
    };
    let report = Report::build(&Inputs {
        ladders: &contribution_impact_ranking::summaries::Ladders::default(),
        repo: "huggingface/candle",
        rev: "upstream/main",
        commit: &git.rev,
        synced_at: Some(items.recorded_at),
        classifier: &classifier,
        scorer: &scorer,
        topics: &topics,
        unbatched: &config.lanes.unbatched,
        waiting: &config.lanes.waiting,
        stacks: &config.stacks,
        rank: &config.rank,
        claims: &claims::Reader::new(config.claims.as_ref()).unwrap(),
        items: &items.items,
        numbers: &[],
        gathered: &gathered,
        repeats: &git.repeats,
        graph: &git.graph,
    });
    let views = Views::build(&report, &items.items, &classifier);
    (report, views)
}

fn report() -> Report {
    built().0
}

/// The checks `number` breaks.
fn checks(report: &Report, number: u64) -> &[Check] {
    &report.change(number).unwrap().checks
}

/// The check named `name` that `number` breaks.
fn check<'a>(report: &'a Report, number: u64, name: &str) -> Option<&'a Check> {
    checks(report, number).iter().find(|c| c.name() == name)
}

#[test]
fn each_check_fires_on_the_fixtures_that_break_it_and_no_others() {
    let report = report();
    let mut breaking: BTreeMap<&str, Vec<u64>> = NAMES.iter().map(|n| (*n, Vec::new())).collect();
    let mut changes: Vec<_> = report.changes.iter().collect();
    changes.sort_by_key(|c| c.number);
    for change in changes {
        for check in &change.checks {
            breaking.get_mut(check.name()).unwrap().push(change.number);
        }
    }
    // Each list below was checked by hand, one pull request at a time.
    let expected: BTreeMap<&str, Vec<u64>> = [
        // The fixture's merges onto the revision record no pull request
        // that merges cleanly and changes nothing there.
        ("already-merged", vec![]),
        // On 2026-11-30 the revision still required minijinja 2, so #4036's
        // bump to 3 was open work (see
        // `a_bump_the_revision_has_caught_up_with_has_landed`).
        ("bump-landed", vec![]),
        // All three say they close #3582, which was closed on 2026-07-30.
        ("fixes-closed", vec![3610, 3624, 3646]),
        // The later pull request of each duplicate pair: #3576 updates the
        // same vendored kernels as #3521; #3624 and #3646 fix what #3610
        // fixes; #3682, #3684 and #3741 make the same change to the CPU
        // kernels' module as #3379; #3723 adds helpers that #3667 and #3668
        // also add; #3801 adds ROCm support after #3424 did; #3823 and
        // #4059 add fused backward passes after #3526; #4082 adds the same
        // backward pass as #4079; and #4160 makes the FP8 storage change
        // that #4110 also contains.
        (
            "duplicates",
            vec![
                3576, 3624, 3646, 3682, 3684, 3723, 3741, 3801, 3823, 4059, 4082, 4160,
            ],
        ),
        // Additions that edit other end points: #3325 moves four Gemma
        // models into a new module, #3379 and #4110 edit other backends,
        // models and examples, #3450 edits two other models, #3458 edits
        // Gemma 4, and #3974 edits the quantized Qwen3 model.
        ("edits-others", vec![3325, 3379, 3450, 3458, 3974, 4110]),
        // Additions with code that the check finds similar to code already
        // at the revision: the wgpu backend (#3379) to Metal's
        // quantize_onto, the ROCm backends (#3424 and #3801) to CUDA's
        // storage methods and Map traits, Granite (#3450) and #4110's model
        // to existing rotary embeddings and decoder layers, and
        // Qwen3-Embedding (#3458) to the quantized Qwen3 model it builds on.
        ("copies-code", vec![3379, 3424, 3450, 3458, 3801, 4110]),
        // More than 400 effective lines, the one-review limit in
        // targets/huggingface-candle.toml.
        (
            "too-large",
            vec![
                2745, 3216, 3325, 3379, 3424, 3450, 3458, 3466, 3665, 3667, 3723, 3768, 3797, 3801,
                3974, 4059, 4110,
            ],
        ),
    ]
    .into();
    assert_eq!(breaking, expected);
}

#[test]
fn a_bump_the_revision_has_caught_up_with_has_landed() {
    // #4137 landed the minijinja bump on 2026-12-01, the day after the
    // fixture was recorded. With the revision's manifests at 3, #4036's
    // bump has landed, and the commit to the line names the pull request.
    let (landed, views) = built_from(
        |_| {},
        |git| {
            for facts in git.facts.iter_mut().filter(|f| f.number == 4036) {
                for bump in facts
                    .files
                    .iter_mut()
                    .flat_map(|file| file.bumps.iter_mut())
                {
                    bump.now = Some("3".to_string());
                }
            }
            let landing = |manifest: &str| Landing {
                manifest: manifest.to_string(),
                name: "minijinja".to_string(),
                commit: "f8d46450fd196af4146ac8551aff6a7989751e1e".to_string(),
                at: "2026-12-01T16:07:21Z".parse().unwrap(),
                subject: "Bump minijinja to 3 (#4137)".to_string(),
                by: Some(4137),
            };
            git.landings.insert(
                4036,
                vec![
                    landing("candle-examples/Cargo.toml"),
                    landing("candle-wasm-examples/chat-template/Cargo.toml"),
                ],
            );
        },
    );
    let check = checks(&landed, 4036)
        .iter()
        .find(|check| check.name() == "bump-landed")
        .expect("bump-landed");
    let Check::BumpLanded { bumps, landings } = check else {
        panic!("{check:?}");
    };
    assert_eq!(bumps.len(), 1);
    assert_eq!(bumps[0].manifests.len(), 2);
    assert_eq!(landings.len(), 2);
    let evidence = "minijinja from 2 to 3 (the revision requires 3); landed by ";
    let html = report::html(&landed, &views).unwrap();
    assert!(
        row(&html, 4036).contains(&format!(
            "<li><a href=\"#check-bump-landed\">bumps what the revision has</a>: {evidence}\
             <a href=\"https://github.com/huggingface/candle/pull/4137\">#4137</a> (<a \
             href=\"https://github.com/huggingface/candle/commit/\
             f8d46450fd196af4146ac8551aff6a7989751e1e\">f8d46450</a>, 2026-12-01)</li>"
        )),
        "{}",
        row(&html, 4036)
    );
    // The overview's May close list gains it.
    let may_close = |html: &str| -> usize {
        let at = html
            .find("<h3>May close <span class=\"tally\" data-all=\"")
            .unwrap();
        let rest = &html[at..];
        let from = rest.find("data-all=\"").unwrap() + "data-all=\"".len();
        rest[from..rest[from..].find('"').unwrap() + from]
            .parse()
            .unwrap()
    };
    let (before, before_views) = built();
    let before_html = report::html(&before, &before_views).unwrap();
    assert_eq!(may_close(&html), may_close(&before_html) + 1);
    let text = report::text(&landed);
    assert!(text.contains(&format!(
        "check: bumps what the revision has: {evidence}#4137 (f8d46450, 2026-12-01)\n"
    )));
    // Before the landing, the bump is open work.
    assert!(
        checks(&report(), 4036)
            .iter()
            .all(|c| c.name() != "bump-landed")
    );
}

#[test]
fn qwen3_embedding_adds_a_model_and_edits_gemma_4() {
    let report = report();
    let Some(Check::EditsOthers { adds, edits }) = check(&report, 3458, "edits-others") else {
        panic!("#3458 breaks no edits-others check");
    };
    assert_eq!(
        adds,
        &[
            "candle-examples/examples/qwen3-embedding",
            "candle-transformers/src/models/quantized_qwen3_embed.rs"
        ]
    );
    let gemma4 = |dir: &str, files: &[&str]| Edited {
        kind: if dir.starts_with("candle-examples") {
            "examples"
        } else {
            "models"
        }
        .into(),
        endpoint: dir.into(),
        files: files.iter().map(|f| format!("{dir}/{f}")).collect(),
    };
    assert_eq!(
        edits,
        &[
            gemma4("candle-examples/examples/gemma4", &["main.rs"]),
            gemma4(
                "candle-transformers/src/models/gemma4",
                &["audio.rs", "config.rs", "mod.rs", "text.rs", "vision.rs"]
            ),
        ]
    );
    // A model added alone breaks no such check.
    assert!(check(&report, 2745, "edits-others").is_none());
}

#[test]
fn open_fixes_of_a_closed_issue_are_flagged_and_the_later_ones_are_duplicates() {
    let report = report();
    let closed = ClosedIssue {
        number: 3582,
        title: "Qwen3: causal_mask shaped (b, 1, tgt, tgt) from a b-independent buffer \u{2192} \
                wrong output for batch size > 1"
            .into(),
        url: "https://github.com/huggingface/candle/issues/3582".into(),
        closed_at: Some("2026-07-30T06:00:10Z".parse().unwrap()),
        reason: Some("completed".into()),
        how: How::Closes,
    };
    let fixes_closed = Check::FixesClosed {
        issues: vec![closed],
    };
    assert_eq!(checks(&report, 3610), std::slice::from_ref(&fixes_closed));
    assert_eq!(
        checks(&report, 3624),
        [
            fixes_closed.clone(),
            Check::Duplicates {
                earlier: vec![3610]
            }
        ]
    );
    assert_eq!(
        checks(&report, 3646),
        [
            fixes_closed,
            Check::Duplicates {
                earlier: vec![3610, 3624]
            }
        ]
    );
    // Neither an open issue nor one missing from the snapshot counts as
    // closed: #4079 closes #4064, which the fixtures don't contain.
    assert!(check(&report, 3576, "fixes-closed").is_none());
    assert!(check(&report, 4079, "fixes-closed").is_none());
}

#[test]
fn a_title_that_only_mentions_a_closed_issue_does_not_claim_to_fix_it() {
    // The test gives #3666 each title in turn.
    let titled = |title: &'static str| {
        let (report, _) = built_with(|items| {
            let item = items.iter_mut().find(|i| i.number == 3666).unwrap();
            item.title = title.into();
        });
        check(&report, 3666, "fixes-closed").is_some()
    };
    assert!(!titled("Follow-up to #3582: fused CPU neox RoPE"));
    assert!(titled("Fix #3582 in the fused CPU neox RoPE"));
}

#[test]
fn the_first_of_a_cluster_duplicates_nothing() {
    let report = report();
    let earlier = |number| match check(&report, number, "duplicates") {
        Some(Check::Duplicates { earlier }) => earlier.clone(),
        _ => Vec::new(),
    };
    assert_eq!(earlier(3526), [] as [u64; 0]);
    assert_eq!(earlier(3613), [] as [u64; 0]);
    assert_eq!(earlier(4059), [3526, 3613, 3724, 3823]);
    assert_eq!(earlier(4079), [] as [u64; 0]);
    assert_eq!(earlier(4082), [4079]);
}

#[test]
fn the_size_check_counts_only_a_stack_heads_own_commits() {
    let report = report();
    // #3668's diff has 2,538 effective lines, but its own commits only 338.
    assert!(check(&report, 3668, "too-large").is_none());
    let Some(Check::TooLarge {
        effective,
        one_review,
        ..
    }) = check(&report, 3667, "too-large")
    else {
        panic!("#3667 breaks no too-large check");
    };
    assert_eq!((*effective, *one_review), (1491.25, 400.0));
}

/// A change's row in the review order, as the page's script draws it: its
/// line of why it is where it is, and its details.
fn row(html: &str, number: u64) -> String {
    let start = html
        .find("<script type=\"application/json\" id=\"rows-data\">")
        .expect("no rows");
    let json = &html[start..];
    let json = &json[json.find('>').unwrap() + 1..json.find("</script>").unwrap()];
    let rows: serde_json::Value = serde_json::from_str(json).unwrap();
    let row = &rows["rows"][number.to_string()];
    let why: Vec<&str> = (row["why"].as_array())
        .unwrap_or_else(|| panic!("no row for #{number}"))
        .iter()
        .filter_map(|part| part.as_str())
        .collect();
    format!("{}\n{}", why.join(" - "), row["detail"].as_str().unwrap())
}

#[test]
fn every_format_shows_the_checks_with_their_evidence() {
    let (report, views) = built();
    let html = report::html(&report, &views).unwrap();
    // A tab lists each check with the pull requests that break it.
    let tab = &html[html.find("<section id=\"checks\"").unwrap()..];
    let tab = &tab[..tab.find("<section id=\"graph\"").unwrap()];
    let mut at = 0;
    for (name, title, count) in [
        ("fixes-closed", "Fixes a closed issue", 3),
        ("duplicates", "Duplicates an open pull request", 12),
        ("edits-others", "Adds an end point and edits others", 6),
        ("too-large", "Too large for one review", 17),
    ] {
        let heading = format!(
            "<section id=\"check-{name}\" class=\"part\">\n<h3>{title}: \
             <span class=\"shown\">{count}</span></h3>"
        );
        let found = tab.find(&heading).unwrap_or_else(|| panic!("{heading}"));
        assert!(found > at, "{name} out of order");
        at = found;
    }
    let entry = |number: u64| {
        let start = tab
            .find(&format!("<a href=\"#pr-{number}\">#{number}</a> "))
            .unwrap();
        let start = tab[..start].rfind("<li").unwrap();
        &tab[start..start + tab[start..].find("</li>").unwrap()]
    };
    assert!(
        entry(3458).contains(" data-topics=\"add-model"),
        "{}",
        entry(3458)
    );
    assert!(entry(3610).contains(
        "<a href=\"https://github.com/huggingface/candle/issues/3582\">#3582</a> Qwen3: \
         causal_mask shaped (b, 1, tgt, tgt) from a b-independent buffer &#x2192; wrong output \
         for batch size &gt; 1, closed 2026-07-30 as completed, after this was opened"
    ));
    // The size check's text states the limit the target sets.
    let mut limited = built().0;
    limited.one_review = 250.0;
    let page = report::html(&limited, &views).unwrap();
    assert!(page.contains("than one review can cover (250 here): "));
    // The tab's link in the navigation counts every broken check.
    assert!(html.contains("<a href=\"#checks\">Checks <span class=\"count\">44</span></a>"));
    // Each row lists its checks.
    assert!(row(&html, 3458).contains(
        "<li><a href=\"#check-edits-others\">adds an end point and edits others</a>: adds \
         candle-examples/examples/qwen3-embedding, \
         candle-transformers/src/models/quantized_qwen3_embed.rs; edits \
         candle-examples/examples/gemma4 (1 file), candle-transformers/src/models/gemma4 (5 \
         files)</li>"
    ));
    assert!(row(&html, 3646).contains(
        "<li><a href=\"#check-duplicates\">duplicates an open pull request</a>: \
         <a href=\"#pr-3610\">#3610</a> (both close #3582; similar titles (1.00), both changing \
         Model::causal_mask); <a href=\"#pr-3624\">#3624</a>"
    ));
    assert!(row(&html, 3610).contains("<a href=\"#check-fixes-closed\">"));
    assert!(!row(&html, 3610).contains("<a href=\"#check-duplicates\">"));
    assert!(!row(&html, 3666).contains("class=\"checks\""));
    // The overview counts them.
    assert!(html.contains(
        "<li><a href=\"#checks\">44 principle checks broken</a> by 27 pull requests: \
         <a href=\"#check-already-merged\">already merged</a> 0, \
         <a href=\"#check-bump-landed\">bumps what the revision has</a> 0, \
         <a href=\"#check-fixes-closed\">fixes a closed issue</a> 3, "
    ));

    let text = report::text(&report);
    assert!(text.contains(
        "       check: fixes a closed issue: #3582, closed 2026-07-30 as completed, after this \
         was opened\n"
    ));
    assert!(text.contains(
        "       check: too large for one review: 1491 effective lines, about 3.7 h; one review \
         covers 400\n"
    ));
    assert!(text.contains(
        "checks: already merged 0, bumps what the revision has 0, fixes a closed issue 3, \
         duplicates an open pull request 12, adds an end point and edits others 6, copies \
         existing code 6, too large for one review 17; 27 pull requests break one or more\n"
    ));

    let csv = report::csv(&report);
    let header: Vec<&str> = csv.lines().next().unwrap().split(',').collect();
    let column = |name: &str| header.iter().position(|h| *h == name).unwrap();
    let line = csv.lines().find(|l| l.contains(",3646,")).unwrap();
    assert!(
        line.contains(",\"fixes-closed, duplicates\",\"fixes a closed issue: #3582, closed"),
        "{line}"
    );
    assert_eq!(column("check_evidence"), column("checks") + 1);
    // Checks are separated by " | ", which no evidence text contains.
    assert!(
        line.contains(" was opened | duplicates an open pull request: #3610 ("),
        "{line}"
    );

    // When the issue was closed before the pull request was opened, the
    // evidence says so.
    let mut later = report;
    let change = later.changes.iter_mut().find(|c| c.number == 3610).unwrap();
    change.created_at = "2026-08-01T00:00:00Z".parse().unwrap();
    assert!(report::text(&later).contains(
        "       check: fixes a closed issue: #3582, closed 2026-07-30 as completed, before this \
         was opened\n"
    ));
    let report = later;

    let json = report.json().unwrap();
    assert!(json.contains("\"checks\": [\n        {\n          \"check\": \"fixes-closed\","));
}
