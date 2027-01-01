//! The report built from the recorded Candle fixtures. It shows every pull
//! request the snapshot note describes, its HTML, CSV, JSON and text agree
//! on the review order, its views fit the backlog on one screen by folding
//! what doesn't fit, and its topics filter every tab.
//!
//! How to re-record the git fixture is described in
//! `tests/candle_stacks.rs`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use contribution_impact_ranking::checks;
use contribution_impact_ranking::claims;
use contribution_impact_ranking::classify::Classifier;
use contribution_impact_ranking::codegraph::CodeGraph;
use contribution_impact_ranking::config::Config;
use contribution_impact_ranking::fixtures::{Fixture, GitFixture, to_ascii_json};
use contribution_impact_ranking::fork;
use contribution_impact_ranking::history;
use contribution_impact_ranking::local::LocalFacts;
use contribution_impact_ranking::model::{ChangedFile, FileStatus, Item, ItemKind, ItemState};
use contribution_impact_ranking::order::{self, Lane};
use contribution_impact_ranking::proposed::{self, Proposal};
use contribution_impact_ranking::relations::{self, Related, Relation, Relations};
use contribution_impact_ranking::repeats::{
    Added, ChangeCopies, Counted, Cut, FamilyRef, Repeats, Replaced, Totals,
};
use contribution_impact_ranking::repo::{Branch, BranchCommit, Tree, WorkClone};
use contribution_impact_ranking::report::{
    self, Alike, BumpReport, BumpedDependency, Inputs, MayClose, Report, TopicCount,
};
use contribution_impact_ranking::scores::{Scorer, Tier};
use contribution_impact_ranking::severity::Severity;
use contribution_impact_ranking::together::{self, LeftOutReason, Plan, Scope};
use contribution_impact_ranking::topics::{self, Topics};
use contribution_impact_ranking::views::{self, Edge, EdgeKind, TreeNode, Views};
use contribution_impact_ranking::workgraph::Evidence;

fn report() -> Report {
    report_of(&[])
}

/// The report of `numbers`, or of every open pull request.
fn report_of(numbers: &[u64]) -> Report {
    built(numbers).0
}

/// The report of every open pull request, and its views.
fn views() -> (Report, Views) {
    built(&[])
}

fn built(numbers: &[u64]) -> (Report, Views) {
    built_with(numbers, "")
}

/// Like [`built`], with `more` appended to the target's config.
fn built_with(numbers: &[u64], more: &str) -> (Report, Views) {
    built_from(numbers, &format!("{}\n{more}", candle_config()))
}

/// The text of Candle's target config.
fn candle_config() -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(root.join("targets/huggingface-candle.toml")).unwrap()
}

/// Candle's target config without `fixes_first`, so that fixes are
/// ordered like other changes. Tests of what the order feeds into, such as
/// merge plans, use it to keep the order they were written for.
fn without_fixes_first() -> String {
    let config = candle_config();
    let kept: Vec<&str> = (config.lines())
        .filter(|line| !line.starts_with("fixes_first"))
        .collect();
    kept.join("\n")
}

/// Candle's target config without any of the settings for fixes and
/// claims: `[fixes]`, `[claims]`, and the settings in `[rank]` that put
/// fixes first.
fn without_fixes_or_claims() -> String {
    let config = candle_config();
    let mut kept = Vec::new();
    let mut skipping = false;
    for line in config.lines() {
        if line.starts_with('[') {
            skipping = ["[fixes]", "[fixes.", "[claims]", "[rank.severity]"]
                .iter()
                .any(|header| line.starts_with(header));
        }
        let ranks_fixes = ["fixes_first", "radius"]
            .iter()
            .any(|key| line.starts_with(key));
        if !skipping && !ranks_fixes {
            kept.push(line);
        }
    }
    kept.join("\n")
}

/// The report of the fixtures and its views, with `text` as the config.
fn built_from(numbers: &[u64], text: &str) -> (Report, Views) {
    built_editing(numbers, text, |_, _| {})
}

/// Like [`built_from`], but applies `edit` to the fixtures first.
fn built_editing(
    numbers: &[u64],
    text: &str,
    edit: impl Fn(&mut Vec<Item>, &mut GitFixture),
) -> (Report, Views) {
    built_moving(numbers, text, edit, &[])
}

/// Like [`built_editing`], with the heads of the pull requests in `moved`
/// marked as moved since the snapshot.
fn built_moving(
    numbers: &[u64],
    text: &str,
    edit: impl Fn(&mut Vec<Item>, &mut GitFixture),
    moved: &[u64],
) -> (Report, Views) {
    built_merging_into(numbers, text, edit, moved, &[])
}

/// Like [`built_moving`], with each change in `branches` merging into the
/// branch given with it.
fn built_merging_into(
    numbers: &[u64],
    text: &str,
    edit: impl Fn(&mut Vec<Item>, &mut GitFixture),
    moved: &[u64],
    branches: &[(u64, &str)],
) -> (Report, Views) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let config = Config::parse(text).unwrap();
    let listing =
        std::fs::read_to_string(root.join("tests/fixtures/huggingface-candle-tree.txt")).unwrap();
    let tree = Tree::from_files(listing.lines().filter(|line| !line.starts_with('#')));
    let classifier = Classifier::new(&config, tree).unwrap();
    let scorer = Scorer::new(&config).unwrap();
    let topics = Topics::new(&config, &classifier).unwrap();
    let mut items = Fixture::load(&root.join("tests/fixtures/huggingface-candle.json")).unwrap();
    let mut git =
        GitFixture::load(&root.join("tests/fixtures/huggingface-candle-git.json")).unwrap();
    edit(&mut items.items, &mut git);
    let gathered = LocalFacts {
        facts: git.facts,
        moved: moved.to_vec(),
        merges_into: (git.merges_into.into_iter())
            .chain(branches.iter().map(|(n, branch)| (*n, branch.to_string())))
            .collect(),
        conflicts: git.conflicts,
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
        numbers,
        gathered: &gathered,
        repeats: &git.repeats,
        graph: &git.graph,
    });
    let views = Views::build(&report, &items.items, &classifier);
    (report, views)
}

/// The views of `report`, a report of the fixtures with Candle's config.
fn views_of(report: &Report) -> Views {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let config = Config::parse(&candle_config()).unwrap();
    let listing =
        std::fs::read_to_string(root.join("tests/fixtures/huggingface-candle-tree.txt")).unwrap();
    let tree = Tree::from_files(listing.lines().filter(|line| !line.starts_with('#')));
    let classifier = Classifier::new(&config, tree).unwrap();
    let items = Fixture::load(&root.join("tests/fixtures/huggingface-candle.json")).unwrap();
    Views::build(report, &items.items, &classifier)
}

/// The `<tbody>` in the HTML of the problem that issue `number` is in.
fn problem_of(html: &str, number: u64) -> &str {
    let at = html
        .find(&format!("<p id=\"issue-{number}\" "))
        .unwrap_or_else(|| panic!("no issue #{number}"));
    let start = html[..at].rfind("<tbody class=\"problem\"").unwrap();
    let end = at + html[at..].find("</tbody>").unwrap();
    &html[start..end]
}

/// The page's rows' data, which its script draws the review order from.
fn rows_data(html: &str) -> serde_json::Value {
    let start = html
        .find("<script type=\"application/json\" id=\"rows-data\">")
        .expect("no rows");
    let json = &html[start..];
    let json = &json[json.find('>').unwrap() + 1..json.find("</script>").unwrap()];
    serde_json::from_str(json).unwrap()
}

/// Each change's row in the review order, as the page's script draws it:
/// its line of why it is where it is, and its details.
fn rows(html: &str) -> BTreeMap<u64, String> {
    let data = rows_data(html);
    (data["rows"].as_object().unwrap().iter())
        .map(|(number, row)| {
            let why: Vec<&str> = (row["why"].as_array().unwrap().iter())
                .filter_map(|part| part.as_str())
                .collect();
            let shown = format!("{}\n{}", why.join(" - "), row["detail"].as_str().unwrap());
            (number.parse().unwrap(), shown)
        })
        .collect()
}

/// A change's row: see [`rows`].
fn row(html: &str, number: u64) -> String {
    rows(html)
        .remove(&number)
        .unwrap_or_else(|| panic!("no row for #{number}"))
}

/// The HTML between `from` and the next heading or `</section>`.
fn part<'a>(html: &'a str, from: &str) -> &'a str {
    let start = html.find(from).unwrap_or_else(|| panic!("no {from}"));
    let rest = &html[start + from.len()..];
    let end = [rest.find("<h3"), rest.find("<h4"), rest.find("</section>")]
        .into_iter()
        .flatten()
        .min()
        .unwrap();
    &html[start..start + from.len() + end]
}

fn link(number: u64) -> String {
    format!("<a href=\"#pr-{number}\">#{number}</a>")
}

/// Splits a CSV record into its fields, undoing RFC 4180 quoting.
fn fields(line: &str) -> Vec<String> {
    let mut fields = vec![String::new()];
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                fields.last_mut().unwrap().push('"');
            }
            '"' => quoted = !quoted,
            ',' if !quoted => fields.push(String::new()),
            c => fields.last_mut().unwrap().push(c),
        }
    }
    fields
}

#[test]
fn every_open_pull_request_has_a_lane_and_a_place_in_it() {
    let report = report();
    assert_eq!(report.changes.len(), 46);
    let mut placed = 0;
    for (lane, numbers) in &report.lanes {
        for (i, number) in numbers.iter().enumerate() {
            let change = report.change(*number).unwrap();
            assert_eq!((change.lane, change.rank), (*lane, i + 1), "#{number}");
        }
        placed += numbers.len();
    }
    assert_eq!(placed, 46);
    // Every base in the same lane as its head comes before it.
    for stack in &report.stacks {
        let head = report.change(stack.number).unwrap();
        for base in &stack.bases {
            let base = report.change(*base).unwrap();
            if base.lane == head.lane {
                assert!(base.rank < head.rank, "#{} #{}", base.number, head.number);
            }
        }
    }
    // High risk goes to the careful lane, low risk to the fast lane, and
    // medium risk to the standard lane.
    let lane = |number| report.change(number).unwrap().lane;
    assert_eq!(lane(3801), Lane::Careful);
    assert_eq!(lane(3666), Lane::Fast);
    assert_eq!(lane(3668), Lane::Standard);
}

#[test]
fn the_fused_backward_passes_are_one_cluster_reviewed_together() {
    let (report, views) = views();
    let fused = [3526, 3613, 3724, 3823, 4059];
    let cluster = report.change(4059).unwrap().cluster.unwrap();
    assert_eq!(report.clusters[cluster], fused);
    let mut ranks: Vec<usize> = fused
        .iter()
        .map(|&n| {
            let change = report.change(n).unwrap();
            assert_eq!(change.lane, Lane::Standard);
            change.rank
        })
        .collect();
    ranks.sort_unstable();
    assert_eq!(ranks[4] - ranks[0], 4, "{ranks:?}");

    let html = report::html(&report, &views).unwrap();
    let section = part(&html, &format!("<h4 id=\"cluster-{}\">", cluster + 1));
    for number in fused {
        assert!(section.contains(&link(number)), "#{number}");
    }
    assert!(section.contains(&format!(
        "<li>{} and {}: both add &lt;RmsNorm as CustomOp2&gt;::bwd</li>",
        link(3526),
        link(4059)
    )));
    assert!(row(&html, 3526).contains(&format!(
        "cluster {}</a> with {}",
        cluster + 1,
        [3613, 3724, 3823, 4059].map(link).join(", ")
    )));
}

#[test]
fn the_conv_transpose1d_pull_requests_are_shown_as_duplicates() {
    let (report, views) = views();
    let html = report::html(&report, &views).unwrap();
    for (number, other) in [(4079, 4082), (4082, 4079)] {
        assert!(
            row(&html, number).contains(&format!("duplicates {}: both close #4064; ", link(other))),
            "{}",
            row(&html, number)
        );
    }
    let cluster = report.change(4079).unwrap().cluster;
    assert!(cluster.is_some() && cluster == report.change(4082).unwrap().cluster);
}

#[test]
fn issues_list_the_pull_requests_that_fix_them() {
    let (report, views) = views();
    let html = report::html(&report, &views).unwrap();
    // The fixture has the pull requests that fix #4064 but not the issue
    // itself, so they inherit no votes from it, and it isn't listed.
    assert!(!report.issues.iter().any(|issue| issue.number == 4064));
    let wgpu = report.issues.iter().find(|i| i.number == 344).unwrap();
    assert_eq!(wgpu.votes, 37);
    // The issue is on the left with its thumbs-up, and its fix is on the
    // right, with how the link between them was found.
    let problem = problem_of(&html, 344);
    assert!(
        problem.contains(
            "<span class=\"rung\" data-issue=\"344\">WebGPU support</span> <small>37 \
             thumbs-up</small></p>"
        ),
        "{problem}"
    );
    let (left, right) = problem.split_once("<td class=\"fix\">").unwrap();
    assert!(left.contains("<td class=\"issue\">"));
    assert!(right.contains(&format!("<p>{} Add experimental wgpu backend", link(3379))));
    assert!(right.contains("says so in its description"));
    assert!(row(&html, 3379).contains(">#344 +37 (body)</a>"));
}

#[test]
fn issues_with_no_fix_are_listed_most_wanted_first() {
    let (report, views) = views();
    // Every open issue either has a fix among the open pull requests or is
    // unclaimed, never both.
    let fixed: BTreeSet<u64> = report.issues.iter().map(|i| i.number).collect();
    let unclaimed: Vec<u64> = report.unclaimed.iter().map(|i| i.number).collect();
    assert_eq!(fixed.len() + unclaimed.len(), report.open_issues);
    assert!(unclaimed.iter().all(|n| !fixed.contains(n)));
    // #346 (AMD support, 60 thumbs-up), #1177 (the model wishlist, 9 and
    // 109 comments) and #2609 (wav2vec2, 8) have no pull request, and come
    // by thumbs-up.
    assert_eq!(unclaimed, [346, 1177, 2609]);
    let wishlist = &report.unclaimed[1];
    assert_eq!((wishlist.votes, wishlist.comments), (9, 109));
    assert_eq!(wishlist.labels, ["help wanted"]);
    assert!(wishlist.mentioned_by.is_empty() && wishlist.alike.is_empty());

    let html = report::html(&report, &views).unwrap();
    // The tab is in the bar with its count, and its section says the same.
    assert!(
        html.contains("<a href=\"#unclaimed\">Unclaimed issues <span class=\"count\">3</span></a>")
    );
    assert!(html.contains("<h2>Open issues with no fix: <span class=\"shown\">3</span></h2>"));
    assert_eq!(report.open_issues, 9);
    assert!(html.contains("In all, 3 of the 9 open issues have no fix waiting; 3 have thumbs-up"));
    let start = html.find("<section id=\"unclaimed\"").unwrap();
    let section = &html[start..start + html[start..].find("</section>").unwrap()];
    let rows: Vec<u64> = section
        .split("<tr id=\"issue-")
        .skip(1)
        .map(|row| row[..row.find('"').unwrap()].parse().unwrap())
        .collect();
    assert_eq!(rows, unclaimed);
    // The table is styled as the review order's, and its two date columns
    // are marked to hide on a phone.
    assert!(section.contains("<table class=\"rows issues sortable\">"));
    assert_eq!(
        section
            .matches("<th scope=\"col\" class=\"num date\"")
            .count(),
        2
    );
    assert_eq!(
        section.matches("<td class=\"num date\">").count(),
        2 * unclaimed.len()
    );
    assert!(html.contains("table.issues .date { display: none; }"));
    // Each row carries what the columns sort by, and says who opened it,
    // when, and its labels.
    assert!(section.contains("data-order=\"1\" data-votes=\"9\" data-comments=\"109\""));
    assert!(section.contains("opened 3 years ago by LaurentMazare &middot; help wanted"));
    assert!(section.contains("<time datetime=\"2023-10-25\">2023-10-25</time>"));
    // The overview counts them and lists the first few, by thumbs-up.
    assert!(html.contains(
        "<a href=\"#unclaimed\">3 open issues</a> have no fix in any open pull request; 3 of \
         them have thumbs-up, and 0 may close without a change</li>"
    ));
    let wanted = &html[html.find("Wanted, with no fix").unwrap()..];
    let wanted = &wanted[..wanted.find("</ul>").unwrap()];
    let listed: Vec<u64> = wanted
        .split("<a class=\"title\" href=\"#issue-")
        .skip(1)
        .map(|a| a[..a.find('"').unwrap()].parse().unwrap())
        .collect();
    assert_eq!(listed, unclaimed);
    assert!(wanted.contains("60 thumbs-up &#xb7; 28 comments"));
    // The topics table counts unclaimed issues apart from those with a fix.
    assert!(html.contains("<th scope=\"col\">Unclaimed issues</th>"));
    let wished: usize =
        report.topics.iter().map(|t| t.unclaimed).sum::<usize>() + report.no_topic.unclaimed;
    assert!(wished >= unclaimed.len());
    // The JSON and the CSV carry the same list, in the same order.
    let json: serde_json::Value = serde_json::from_str(&report.json().unwrap()).unwrap();
    let numbers: Vec<u64> = json["unclaimed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["number"].as_u64().unwrap())
        .collect();
    assert_eq!(numbers, unclaimed);
    let csv = report::unclaimed_csv(&report);
    let mut lines = csv.split("\r\n");
    let header = fields(lines.next().unwrap());
    assert_eq!(&header[..3], ["number", "title", "url"]);
    assert_eq!(header.len(), 19);
    let from_csv: Vec<Vec<String>> = lines.filter(|l| !l.is_empty()).map(fields).collect();
    assert!(from_csv.iter().all(|row| row.len() == header.len()));
    let csv_numbers: Vec<&str> = from_csv.iter().map(|row| row[0].as_str()).collect();
    assert_eq!(csv_numbers, ["346", "1177", "2609"]);
    assert_eq!(from_csv[1][6..9], ["9", "109", "help wanted"]);
    // None of the three may close: all have thumbs-up. #2609 has been
    // quiet since 2024-11-11, two years before the snapshot.
    assert!(report.unclaimed.iter().all(|i| i.may_close.is_empty()));
    let wav2vec2 = &report.unclaimed[2];
    assert_eq!(wav2vec2.quiet_days, 749);
    assert!(!wav2vec2.question);
    assert!(section.contains("<time datetime=\"2024-11-11\">2024-11-11</time></td></tr>"));
    assert!(html.contains("0 <span class=\"tag\">may close</span> without a change"));
    // With none that may close, there is no toggle to offer.
    assert!(!html.contains("id=\"only-close\""));
}

#[test]
fn a_report_of_chosen_changes_links_what_it_leaves_out_to_github() {
    // The same edits as above, in a report of #3458 alone: the unclaimed
    // list is still the whole backlog, #3458 is on the page, and #4110,
    // which fixes #3985, is not, so #3985 is linked to GitHub.
    let (report, views) = built_editing(&[3458], &candle_config(), |items, _| {
        let pr = items.iter_mut().find(|i| i.number == 3458).unwrap();
        pr.body
            .push_str("\n\nRelated to #2609, which this doesn't close.");
        let issue = items.iter_mut().find(|i| i.number == 2609).unwrap();
        issue.title = "wav2vec2 accelerator device support".into();
    });
    let (whole, _) = built(&[]);
    assert_eq!(report.unclaimed.len(), whole.unclaimed.len());
    assert!(report.change(4110).is_none() && report.change(3458).is_some());
    let issue = report.unclaimed.iter().find(|i| i.number == 2609).unwrap();
    assert_eq!(issue.mentioned_by, [3458]);
    assert!(issue.alike.iter().any(|a| a.number == 3985 && a.fixed));
    let html = report::html(&report, &views).unwrap();
    let row = &html[html.find("<tr id=\"issue-2609\"").unwrap()..];
    let row = &row[..row.find("</tr>").unwrap()];
    assert!(row.contains("mentioned, not fixed, by <a href=\"#pr-3458\">#3458</a>"));
    assert!(row.contains(
        "title like <a href=\"https://github.com/huggingface/candle/issues/3985\">#3985</a>"
    ));
    // Scoped the other way, #3458 is off the page and #3985 is on it.
    let (report, views) = built_editing(&[4110], &candle_config(), |items, _| {
        let pr = items.iter_mut().find(|i| i.number == 3458).unwrap();
        pr.body
            .push_str("\n\nRelated to #2609, which this doesn't close.");
        let issue = items.iter_mut().find(|i| i.number == 2609).unwrap();
        issue.title = "wav2vec2 accelerator device support".into();
    });
    let html = report::html(&report, &views).unwrap();
    let row = &html[html.find("<tr id=\"issue-2609\"").unwrap()..];
    let row = &row[..row.find("</tr>").unwrap()];
    assert!(row.contains(
        "mentioned, not fixed, by <a href=\"https://github.com/huggingface/candle/pull/3458\">#3458</a>"
    ));
    assert!(row.contains("title like <a href=\"#issue-3985\">#3985</a>"));
}

#[test]
fn a_question_asks_and_a_negated_auxiliary_reports() {
    use contribution_impact_ranking::report::is_question;
    for title in [
        "Is there a way to print tensor while debugging?",
        "How to load LoRA adapter along with the GGUF model",
        "Can I add Qwen Instruct models",
        "Any plan to support exl2 quantization",
        "Model support: wav2vec2?",
    ] {
        assert!(is_question(title), "{title:?}");
    }
    for title in [
        "Can't loop over model implementation based off examples more than N times",
        "Does not build on aarch64 with the cuda feature",
        "Cannot find tensor weight",
        "Demo showing how to load in candle computer vision model using webcam",
        "When the batch is empty, matmul panics",
        "Model support: wav2vec2",
    ] {
        assert!(!is_question(title), "{title:?}");
    }
}

#[test]
fn a_question_may_wear_a_tag_or_a_curly_apostrophe() {
    use contribution_impact_ranking::report::is_question;
    // A tag in front doesn't hide the question, and the fullwidth question
    // mark is one too.
    for title in [
        "[Question] How to load a GGUF",
        "Question: how to set the seed",
        "Rust: How to handle models with several safetensors files",
        "[Bug]: Is the seed used\u{FF1F}",
        "Does the Metal backend support bf16\u{FF1F}",
    ] {
        assert!(is_question(title), "{title:?}");
    }
    // A negated auxiliary reports something, whichever apostrophe it has.
    for title in [
        "Can't load the model",
        "Can\u{2019}t load the model",
        "Doesn\u{2019}t build on aarch64",
        "[Bug]: Can\u{2019}t load the model",
        // Two words before the colon are the title, not a tag.
        "Model support: wav2vec2",
    ] {
        assert!(!is_question(title), "{title:?}");
    }
}

#[test]
fn a_merged_change_in_the_report_fixes_nothing_for_either_tab() {
    // A report of #4110 alone, once #4110 has merged: #3985, which it
    // fixed, is still open, so it is unclaimed, and not also on the
    // Issues tab. The two tabs split the open issues between them.
    let (report, views) = built_editing(&[4110], &candle_config(), |items, _| {
        let pr = items.iter_mut().find(|i| i.number == 4110).unwrap();
        pr.state = ItemState::Merged;
    });
    let (whole, _) = built(&[]);
    assert!(whole.issues.iter().any(|i| i.number == 3985));
    assert!(report.issues.is_empty());
    let unclaimed: Vec<u64> = report.unclaimed.iter().map(|i| i.number).collect();
    assert!(unclaimed.contains(&3985) && unclaimed.contains(&1810));
    let html = report::html(&report, &views).unwrap();
    assert_eq!(html.matches("id=\"issue-3985\"").count(), 1);
    let text = report::text(&report);
    assert_eq!(text.matches("#3985").count(), 1, "{text}");
}

#[test]
fn a_topic_with_only_unclaimed_issues_has_no_plan_to_make() {
    // #346 comes to ask about ONNX, a topic no open pull request has, in
    // a report of #3458 alone. The topic is counted for its unclaimed
    // issue, and has no pull request to plan with.
    let (report, _) = built_editing(&[3458], &candle_config(), |items, _| {
        let issue = items.iter_mut().find(|i| i.number == 346).unwrap();
        issue.title = "Does the ONNX export run on AMD hardware".into();
    });
    let change = report.change(3458).unwrap();
    let onnx = report.topics.iter().find(|t| t.name == "onnx").unwrap();
    assert_eq!((onnx.changes, onnx.issues, onnx.unclaimed), (0, 0, 1));
    let only_issues: Vec<&str> = report
        .topics
        .iter()
        .filter(|t| t.changes == 0)
        .map(|t| t.name.as_str())
        .collect();
    assert!(only_issues.iter().all(|t| !change.has_topic(t)));
    let named = together::topics_with_changes(&report);
    assert!(!named.is_empty());
    assert!(named.iter().all(|t| !only_issues.contains(t)));
    assert!(named.iter().all(|name| change.has_topic(name)));
    assert!(Scope::Topic("onnx".into(), 5).changes(&report).is_empty());
}

#[test]
fn a_quiet_issue_with_no_thumbs_up_that_is_a_question_may_close() {
    // #2609 loses its thumbs-up and becomes a question: quiet for two
    // years, unanswered and unwanted, it may close without a change. #346
    // stays quiet for only a few months, so it may not.
    let (report, views) = built_editing(&[], &candle_config(), |items, _| {
        let issue = items.iter_mut().find(|i| i.number == 2609).unwrap();
        issue.thumbs_up = 0;
        issue.title = "Any plan to support wav2vec2?".into();
    });
    let issue = report.unclaimed.iter().find(|i| i.number == 2609).unwrap();
    assert!(issue.question);
    assert_eq!(
        issue.may_close,
        [
            "quiet for 2 years",
            "a question",
            "no thumbs-up or comments"
        ]
    );
    let amd = report.unclaimed.iter().find(|i| i.number == 346).unwrap();
    assert!(amd.quiet_days < 365 && amd.may_close.is_empty());
    let html = report::html(&report, &views).unwrap();
    let row = &html[html.find("<tr id=\"issue-2609\"").unwrap()..];
    let row = &row[..row.find("</tr>").unwrap()];
    // Its new title no longer matches the add-model rule.
    assert!(row.starts_with("<tr id=\"issue-2609\" data-topics=\"\" data-close=\"1\""));
    assert!(row.contains(
        "<span class=\"rung\" data-issue=\"2609\">Any plan to support wav2vec2?</span> \
         <span class=\"tag\">may close</span><br>"
    ));
    assert!(row.contains("may close: quiet for 2 years, a question, no thumbs-up or comments"));
    // The browser must not restore the box's state: the rows it hides are
    // only hidden once the script has seen it checked.
    assert!(html.contains(
        "<input type=\"checkbox\" id=\"only-close\" autocomplete=\"off\"> Only the <span \
         class=\"close-count\">1</span> that may close"
    ));
    assert!(html.contains("onlyClose.addEventListener('change', apply);\n    apply();"));
    let csv = report::unclaimed_csv(&report);
    let line = csv.split("\r\n").find(|l| l.starts_with("2609,")).unwrap();
    let row = fields(line);
    assert_eq!(
        &row[12..],
        [
            "749",
            "yes",
            "quiet for 2 years, a question, no thumbs-up or comments",
            "",
            "",
            "",
            "",
        ]
    );
}

#[test]
fn an_unclaimed_issue_names_what_mentions_it_and_what_its_title_is_like() {
    // #3458 comes to mention wav2vec2's issue without fixing it, and
    // #2609's title becomes like #3985's, which #4110 fixes.
    let (report, views) = built_editing(&[], &candle_config(), |items, _| {
        let pr = items.iter_mut().find(|i| i.number == 3458).unwrap();
        pr.body
            .push_str("\n\nRelated to #2609, which this doesn't close.");
        let issue = items.iter_mut().find(|i| i.number == 2609).unwrap();
        issue.title = "wav2vec2 accelerator device support".into();
    });
    let issue = report.unclaimed.iter().find(|i| i.number == 2609).unwrap();
    assert_eq!(issue.mentioned_by, [3458]);
    assert_eq!(
        issue.alike,
        [Alike {
            number: 3985,
            words: vec!["accelerator".into(), "device".into()],
            fixed: true,
        }]
    );
    // A mention is not a fix: #2609 stays unclaimed and #3458 inherits
    // nothing from it.
    assert!(report.issues.iter().all(|i| i.number != 2609));
    assert!(report.change(3458).unwrap().votes.through.is_empty());
    let html = report::html(&report, &views).unwrap();
    let row = &html[html.find("<tr id=\"issue-2609\"").unwrap()..];
    let row = &row[..row.find("</tr>").unwrap()];
    assert!(row.contains("mentioned, not fixed, by <a href=\"#pr-3458\">#3458</a>"));
    assert!(row.contains(
        "title like <a href=\"#issue-3985\">#3985</a> (accelerator, device), which has a fix \
         waiting"
    ));
    assert!(html.contains("1 is mentioned by an open pull request, and 1 has a title like"));
    // The CSV says the same, with the shared words joined as every other
    // list is.
    let csv = report::unclaimed_csv(&report);
    let line = csv.split("\r\n").find(|l| l.starts_with("2609,")).unwrap();
    assert!(
        fields(line).contains(&"#3985 (accelerator, device, has a fix)".to_string()),
        "{line}"
    );
}

#[test]
fn the_3668_stack_shows_its_bases_and_comes_after_them() {
    let (report, views) = views();
    let html = report::html(&report, &views).unwrap();
    let head = row(&html, 3668);
    assert!(head.contains(&format!(
        "stacked on {}: 8 commits of its own (3 merges), +293 -139",
        [3664, 3665, 3666, 3667].map(link).join(", ")
    )));
    assert!(
        head.contains(
            "320 lines, 48 min<small>in its own commits; source 228, examples 183 at 0.5"
        ),
        "{head}"
    );
    assert!(row(&html, 3684).contains(&format!("stacked on {}:", link(3682))));
    assert!(row(&html, 3667).contains(&format!("base of {}", link(3668))));
    // Bases in the head's lane come before it; #3666 is low risk, so it is
    // in the fast lane.
    let rank = |number| report.change(number).unwrap().rank;
    for base in [3664, 3665, 3667] {
        assert!(rank(base) < rank(3668), "#{base}");
    }
    assert_eq!(report.change(3666).unwrap().lane, Lane::Fast);
    let series = part(&html, "<h4>Series ");
    assert!(series.contains(&link(3668)) && series.contains(&link(3664)));
}

#[test]
fn the_packed_neon_gemm_overlaps_the_cpu_series_in_three_files() {
    let (report, views) = views();
    let html = report::html(&report, &views).unwrap();
    // A row lists its overlaps from the page's data when opened. The data
    // keeps each pair once, naming files by their place in a list.
    let neon = row(&html, 3723);
    assert!(neon.contains("<details class=\"overlaps\" data-pr=\"3723\"><summary>overlaps "));
    let data = rows_data(&html);
    let names = data["names"].as_array().unwrap();
    let overlap = (data["overlaps"].as_array().unwrap().iter())
        .find(|o| o[0] == 3667 && o[1] == 3723)
        .expect("an overlap with #3667");
    let files: Vec<&str> = (overlap[2].as_array().unwrap().iter())
        .map(|file| names[file[0].as_u64().unwrap() as usize].as_str().unwrap())
        .collect();
    assert_eq!(
        files,
        [
            "candle-core/src/quantized/mod.rs",
            "candle-core/src/quantized/neon.rs",
            "candle-core/src/utils.rs",
        ]
    );
    assert!(neon.contains(&format!(
        "duplicates {}: both add vdot_laneq, par_chunks_mut; the same change to \
         candle-core/src/utils.rs",
        link(3667)
    )));
}

#[test]
fn the_qwen3_embedding_model_add_shows_what_else_it_changes() {
    let (report, views) = views();
    let html = report::html(&report, &views).unwrap();
    assert!(
        row(&html, 3458).contains(
            "model-add also changes 6 files: candle-transformers/src/models/gemma4 (5 files), \
             candle-examples/examples/gemma4</small>"
        ),
        "{}",
        row(&html, 3458)
    );
}

#[test]
fn every_format_has_the_same_order_and_is_ascii() {
    let (report, views) = views();
    let order: Vec<(String, String, String)> = report
        .lanes_shown()
        .iter()
        .flat_map(|lane| {
            report.lanes[lane]
                .iter()
                .enumerate()
                .map(|(i, n)| (lane.name().to_string(), (i + 1).to_string(), n.to_string()))
        })
        .collect();

    let csv = report::csv(&report);
    let mut lines = csv.split("\r\n");
    let header = fields(lines.next().unwrap());
    assert_eq!(&header[..4], ["lane", "place", "number", "title"]);
    let rows: Vec<Vec<String>> = lines.filter(|l| !l.is_empty()).map(fields).collect();
    assert!(rows.iter().all(|row| row.len() == header.len()));
    let from_csv: Vec<(String, String, String)> = rows
        .iter()
        .map(|row| (row[0].clone(), row[1].clone(), row[2].clone()))
        .collect();
    assert_eq!(from_csv, order);
    let title = rows.iter().find(|row| row[2] == "3668").unwrap();
    assert!(title[3].starts_with("cpu-optimization: wire f16kv changes to Qwen3"));

    let json: serde_json::Value = serde_json::from_str(&report.json().unwrap()).unwrap();
    let standard: Vec<u64> = json["lanes"]["standard"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_u64().unwrap())
        .collect();
    assert_eq!(standard, report.lanes[&Lane::Standard]);
    let head = json["changes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["number"] == 3668)
        .unwrap();
    assert_eq!(head["risk"]["tier"], "medium");
    assert_eq!(
        head["size"]["classes"]["examples"],
        serde_json::json!([183, 0.5])
    );

    let html = report::html(&report, &views).unwrap();
    let text = report::text(&report);
    for (name, output) in [("html", &html), ("csv", &csv), ("text", &text)] {
        assert!(output.is_ascii(), "{name}");
    }
    let lanes = format!(
        "lanes: fast {}, standard {}, careful {}\n",
        report.lanes[&Lane::Fast].len(),
        report.lanes[&Lane::Standard].len(),
        report.lanes[&Lane::Careful].len()
    );
    assert!(text.contains(&lanes), "{text}");
    let rank = report.change(3668).unwrap().rank;
    assert!(text.contains(&format!(
        "       lane standard, place {rank} of {}, score ",
        report.lanes[&Lane::Standard].len()
    )));
}

#[test]
fn a_pull_request_keeps_its_place_when_only_some_are_reported() {
    let all = report();
    let some = report_of(&[3668, 3666]);
    assert_eq!(
        some.changes.iter().map(|c| c.number).collect::<Vec<_>>(),
        [3668, 3666]
    );
    for number in [3668, 3666] {
        let (full, part) = (all.change(number).unwrap(), some.change(number).unwrap());
        assert_eq!((part.lane, part.rank), (full.lane, full.rank), "#{number}");
    }
    // The lanes still place every open pull request, so #3668's bases come
    // before it although they aren't reported, while the text's lane counts
    // cover only the pull requests reported.
    assert_eq!(some.lanes, all.lanes);
    let text = report::text(&some);
    let standard = all.lanes[&Lane::Standard].len();
    let rank = all.change(3668).unwrap().rank;
    assert!(text.contains(&format!(
        "       lane standard, place {rank} of {standard}, score "
    )));
    assert!(
        text.contains("lanes: fast 1, standard 1, careful 0\n"),
        "{text}"
    );
}

#[test]
fn repeated_code_is_mapped_with_its_copies_and_the_pull_requests_editing_them() {
    let (report, views) = views();
    let repeats = &report.repeats;
    let family = |name: &str| {
        repeats
            .families()
            .find(|f| f.name() == name)
            .unwrap_or_else(|| panic!("no family {name}"))
    };
    // RoPE: each model defines its own, and there is no shared version.
    let new = family("RotaryEmbedding::new");
    assert_eq!((new.copies.len(), new.files()), (30, 30));
    assert!(
        new.copies
            .iter()
            .all(|c| c.endpoint.is_some() && c.file.starts_with("candle-transformers/src/models/"))
    );
    assert!(new.shared().is_empty());
    assert_eq!(
        new.other_names()[0],
        "DeepSeekV2RotaryEmbedding::new_unscaled"
    );
    // The pull requests that edit one of the 30 copies: #3520, for one,
    // builds the tables in f32 in one of them.
    assert_eq!(new.changes, [3236, 3458, 3520]);
    assert_eq!(
        family("RotaryEmbedding::apply_rotary_emb_qkv").copies.len(),
        23
    );
    let rope = &repeats.pieces[3];
    assert_eq!(rope.name, "RotaryEmbedding");
    // Its constructors and its apply methods are separate families, written
    // in mostly the same files, so its 68 copies are in 39 files.
    let sizes: Vec<usize> = rope.families.iter().map(|f| f.copies.len()).collect();
    assert_eq!(sizes, [30, 23, 5, 3, 3, 2, 2]);
    assert_eq!((rope.copies(), rope.files()), (68, 39));
    assert_eq!(repeats.copied_files(), 173);
    // Each family has the kind of end point its copies are in, and the
    // classes' totals add up to the whole: RoPE is in models, and most
    // repeated code is.
    assert!(
        rope.families
            .iter()
            .all(|f| f.class.as_deref() == Some("models"))
    );
    let classes: Vec<(Option<&str>, usize, usize, usize, usize)> = (repeats.classes.iter())
        .map(|t| {
            (
                t.class.as_deref(),
                t.pieces,
                t.families,
                t.copies,
                t.replaced,
            )
        })
        .collect();
    assert_eq!(
        classes,
        [
            (Some("models"), 133, 313, 1103, 13955),
            (None, 25, 26, 85, 1349),
            (Some("backends"), 4, 5, 12, 139)
        ]
    );
    let all = repeats.totals(|_| true);
    assert_eq!(
        (all.pieces, all.families, all.copies, all.replaced),
        (162, 344, 1200, 15443)
    );
    let sum = |of: fn(&Totals) -> usize| repeats.classes.iter().map(of).sum::<usize>();
    assert_eq!(
        (
            sum(|t| t.pieces),
            sum(|t| t.families),
            sum(|t| t.copies),
            sum(|t| t.replaced),
            sum(|t| t.shared),
            sum(|t| t.edited)
        ),
        (
            all.pieces,
            all.families,
            all.copies,
            all.replaced,
            all.shared,
            all.edited
        )
    );
    // The open pull requests that add copies are kept beside those that
    // edit them: #3458 edits a copy of the constructor and adds one of each
    // method, and #3450 adds two copies of the apply method.
    let counted = |list: &[Counted]| -> Vec<(u64, usize)> {
        list.iter().map(|c| (c.number, c.count)).collect()
    };
    assert_eq!(counted(&rope.families[0].adding), [(3458, 1), (4110, 1)]);
    assert_eq!(
        counted(&rope.families[1].adding),
        [(3450, 2), (3458, 1), (4110, 1)]
    );
    assert!(rope.families.iter().all(|f| f.replacing.is_empty()));
    // rotate_half: candle-nn's copy is the shared version that the models'
    // copies could call.
    let half = family("rotate_half");
    assert_eq!(half.copies.len(), 8);
    let shared: Vec<&str> = half.shared().iter().map(|c| c.file.as_str()).collect();
    assert_eq!(shared, ["candle-nn/src/rotary_emb.rs"]);
    assert_eq!(
        half.replaced(),
        half.copies[1..].iter().map(|c| c.lines()).sum::<usize>()
    );
    // Most models' repeat_kv methods call the shared one, so the only
    // copies are llama2_c's and its quantized version's, which repeat a
    // different layout.
    let kv: Vec<Vec<&str>> = repeats
        .families()
        .filter(|f| f.copies.iter().any(|c| c.item.ends_with("::repeat_kv")))
        .map(|f| f.copies.iter().map(|c| c.file.as_str()).collect())
        .collect();
    assert_eq!(
        kv,
        [[
            "candle-transformers/src/models/llama2_c.rs",
            "candle-transformers/src/models/quantized_llama2_c.rs"
        ]]
    );
    // Tests, examples and test-module files aren't compared, and pieces are
    // ordered by the lines a shared version would replace, most first.
    assert!(repeats.families().flat_map(|f| &f.copies).all(|c| {
        !c.file.starts_with("candle-examples")
            && !c.file.contains("/tests/")
            && c.file != "candle-metal-kernels/src/tests.rs"
    }));
    assert!(
        repeats
            .pieces
            .windows(2)
            .all(|w| w[0].replaced() >= w[1].replaced())
    );
    assert_eq!(
        (repeats.families().count(), repeats.replaced()),
        (344, 15443)
    );

    // The tab lists each piece under its topics, and each family with its
    // copies (linked at the revision's commit), its shared version, and the
    // pull requests that edit it.
    let html = report::html(&report, &views).unwrap();
    assert!(html.contains("<a href=\"#repeats\">Repeated code <span class=\"count\">162</span>"));
    assert!(html.contains(
        "across the 379 Rust files outside tests, examples, docs and generated at \
         <code>upstream/main</code> that is similar enough"
    ));
    let piece = part(&html, "<h3 id=\"repeat-RotaryEmbedding\">");
    let start = html.find("<h3 id=\"repeat-RotaryEmbedding\">").unwrap();
    let entry = &html[html[..start].rfind("<div class=\"entry\"").unwrap()..start];
    for topic in &report.change(3520).unwrap().topics {
        assert!(entry.contains(&topic.name), "{entry}");
    }
    assert!(piece.contains("<td>30 in 30 files</td>"), "{piece}");
    assert!(
        piece.contains("7 families, 68 copies in 39 files; one shared version"),
        "{piece}"
    );
    assert!(html.contains("344 families containing 1200 copies in 173 files, out of 3920 items"));
    // A piece is also listed under the topics of the pull requests that
    // copy its code or replace copies of it.
    let entry_of = |name: &str| {
        let slug: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let start = html.find(&format!("<h3 id=\"repeat-{slug}\">")).unwrap();
        &html[html[..start].rfind("<div class=\"entry\"").unwrap()..start]
    };
    let mut checked = 0;
    for copies in &report.repeats.changes {
        for family in copies.adds.iter().filter_map(|a| a.family.as_ref()) {
            for topic in &report.change(copies.number).unwrap().topics {
                assert!(
                    entry_of(&family.piece).contains(&topic.name),
                    "{}",
                    family.piece
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 0);
    assert!(piece.contains(&format!(
        "<td><div>edit: {}, {}, {}</div><div>add 2 copies: {}, {}</div></td>",
        link(3236),
        link(3458),
        link(3520),
        link(3458),
        link(4110)
    )));
    assert!(piece.contains(&format!(
        "<div>edit: {}, {}</div><div>add 4 copies: {} (2), {}, {}</div>",
        link(3666),
        link(3668),
        link(3450),
        link(3458),
        link(4110)
    )));
    assert!(piece.contains("one shared version per family would replace"));
    assert!(
        piece.contains(" lines. 3 open pull requests add 6 copies.</p>"),
        "{piece}"
    );
    assert!(piece.contains("<th scope=\"col\">Open pull requests</th>"));
    // Each family row has its class, and the tab can show one class, with
    // its counts in place of those of all the code.
    assert!(piece.contains("<tr data-class=\"models\"><td><code>RotaryEmbedding::new</code>"));
    assert!(html.contains(
        "<select id=\"repeat-class\" autocomplete=\"off\"><option value=\"\">all (344 \
         families)</option><option value=\"models\">models (313 families)</option><option \
         value=\"(outside)\">outside every end point (26 families)</option><option \
         value=\"backends\">backends (5 families)</option></select>"
    ));
    assert!(html.contains(
        "<p class=\"note\"><span data-class-totals=\"\">344 families containing 1200 copies in \
         173 files, out of 3920 items compared;"
    ));
    assert!(html.contains(
        "<span data-class-totals=\"models\" class=\"off-class\">In models, 313 families \
         containing 1103 copies in 142 files, out of 3920 items compared; one shared version \
         per family would replace 13955 lines. 5 families already have a shared version, and \
         open pull requests edit 11 families.</span>"
    ));
    assert!(html.contains(
        "<span data-class-totals=\"(outside)\" class=\"off-class\">Outside every end point, \
         26 families"
    ));
    // A piece with families of two classes has a note for each, which the
    // filter shows in place of the whole's. No piece of Candle's has, so
    // one of RoPE's families is taken to be in a backend.
    let (mut mixed, mixed_views) = self::views();
    let rope = &mut mixed.repeats.pieces[3];
    rope.families[6].class = Some("backends".into());
    let lines = rope.families[6].replaced();
    let whole = rope.replaced();
    let html_mixed = report::html(&mixed, &mixed_views).unwrap();
    let note = part(&html_mixed, "<h3 id=\"repeat-RotaryEmbedding\">");
    assert!(note.contains(&format!(
        "<p class=\"note\"><span data-class-totals=\"\">7 families, 68 copies in 39 files; one \
         shared version per family would replace {whole} lines. 3 open pull requests add 6 \
         copies.</span><span data-class-totals=\"backends\" class=\"off-class\">1 family, 2 \
         copies in 2 files; one shared version per family would replace {lines} lines.</span>\
         <span data-class-totals=\"models\" class=\"off-class\">6 families, 66 copies in "
    )));
    // A piece of one class has one note.
    assert!(!piece.contains("<p class=\"note\"><span"));
    // The overview's line has the same choice.
    assert!(html.contains(
        "<li><span data-class-totals=\"\"><a href=\"#repeats\">162 pieces of repeated code</a> \
         in 344 families of copies, which would replace 15443 lines; open pull requests edit 13 \
         families</span><span data-class-totals=\"models\" class=\"off-class\"><a \
         href=\"#repeats\">133 pieces of repeated code</a> in models: 313 families of copies, \
         which would replace 13955 lines; open pull requests edit 11 families</span>"
    ));
    let half = part(&html, "<h3 id=\"repeat-rotate_half\">");
    let nn = format!(
        "<a href=\"https://github.com/huggingface/candle/blob/{}/candle-nn/src/rotary_emb.rs\
         #L583-L588\"><code>candle-nn/src/rotary_emb.rs</code>:583</a>",
        report.commit
    );
    assert!(half.contains(&format!("<td>{nn}</td>")), "{half}");
    assert!(half.contains(&format!(
        "<li>{nn} <code>rotate_half</code>, 6 lines, 100% similar, shared</li>"
    )));
    // A row says what repeated code it edits, linked to its piece.
    assert!(row(&html, 3520).contains(
        "edits <a href=\"#term-repeated-code\">repeated code</a>: 1 family</summary><ul><li>\
         <a href=\"#repeat-RotaryEmbedding\"><code>RotaryEmbedding::new</code></a>: 30 copies \
         in 30 files</li></ul>"
    ));
    let text = report::text(&report);
    assert!(text.contains(
        "repeated code: 344 families of 1200 copies in 173 files, among the 3920 items \
         compared in 379 files; one version of each would replace 15443 lines"
    ));
    let rope = &report.repeats.pieces[3];
    assert!(text.contains(&format!(
        "\n  RotaryEmbedding: {} lines, 68 copies in 39 files; RotaryEmbedding::new 30, ",
        rope.replaced()
    )));
    assert!(text.contains(" and 4 more; 3 open pull requests add 6 copies\n"));
    assert!(text.contains(
        "\n  by end point: models 133 pieces, 313 families of 1103 copies in 142 files, 13955 \
         lines; outside every end point 25 pieces, 26 families of 85 copies in 23 files, 1349 \
         lines; backends 4 pieces, 5 families of 12 copies in 8 files, 139 lines\n"
    ));
    assert!(text.contains("       edits repeated code: RotaryEmbedding::new (30 copies)\n"));

    // Only open pull requests count as editing a family: once closed,
    // #3520 is still reported, but not as editing it.
    let (closed, _) = built_editing(&[3520], &candle_config(), |items, _| {
        let item = items.iter_mut().find(|i| i.number == 3520).unwrap();
        item.state = ItemState::Closed;
    });
    let new = closed
        .repeats
        .families()
        .find(|f| f.name() == "RotaryEmbedding::new")
        .unwrap();
    assert_eq!(new.changes, [3236, 3458]);
    assert!(closed.change(3520).is_some());
    // The same holds for adding copies: once #3450 is closed, its two
    // copies of the apply method aren't counted.
    let (closed, _) = built_editing(&[3450], &candle_config(), |items, _| {
        let item = items.iter_mut().find(|i| i.number == 3450).unwrap();
        item.state = ItemState::Closed;
    });
    let apply = closed
        .repeats
        .families()
        .find(|f| f.name() == "RotaryEmbedding::apply_rotary_emb_qkv")
        .unwrap();
    assert!(apply.adding.iter().all(|c| c.number != 3450));
    assert_eq!(apply.adding.len(), 2);

    // A map of repeated code that couldn't be read gives a warning, and the
    // rest of the report is still built.
    let (failed, _) = built_editing(&[3520], &candle_config(), |_, git| {
        git.repeats = Repeats::failed("git cat-file failed".into());
    });
    assert!(
        failed
            .warnings
            .contains(&"repeated code wasn't mapped: git cat-file failed".to_string())
    );
    assert!(failed.repeats.pieces.is_empty() && failed.change(3520).is_some());
}

#[test]
fn conflicts_raise_a_score_and_each_row_lists_them() {
    // Without fixes first, so that the score is the product alone.
    let (report, views) = built_from(&[], &without_fixes_first());
    let html = report::html(&report, &views).unwrap();
    // The conv_transpose1d pair conflict in the backward pass and its
    // tests. #3724 conflicts with two of the fused backward passes, and
    // with #3612 in a test file.
    assert_eq!(report.change(4079).unwrap().conflicts, [4082]);
    assert_eq!(report.change(4082).unwrap().conflicts, [4079]);
    let fused = report.change(3724).unwrap();
    assert_eq!(fused.conflicts, [3612, 3823, 4059]);
    let votes = fused.votes.total();
    assert_eq!(
        fused.score,
        ((1 + votes) as f64).powi(2) * 4.0 / fused.size.hours.max(order::MIN_HOURS)
    );
    let product = match votes {
        0 => "(1 + 3 conflicts) over ".to_string(),
        n => format!(
            "(1 + {n} vote{})<sup>2</sup> x (1 + 3 conflicts) over ",
            if n == 1 { "" } else { "s" }
        ),
    };
    assert!(row(&html, 3724).contains(&product), "{product}");
    assert!(row(&html, 4079).contains(
        "<a href=\"#term-conflicts\">conflicts</a> with 1 pull request</summary><ul><li>\
         <a href=\"#pr-4082\">#4082</a>: <code>candle-core/src/backprop.rs</code>, \
         <code>candle-core/tests/conv_tests.rs</code></li></ul>"
    ));
    // A pull request that conflicts with the revision needs a rebase, and
    // its conflicts with other pull requests aren't known.
    let stale = report.change(3668).unwrap();
    assert!(stale.conflicts_with_rev && stale.conflicts.is_empty());
    assert!(row(&html, 3668).contains(&format!(
        "<small>score {:.1}: no votes, over 48 min; it conflicts with <code>upstream/main</code>, \
         so its conflicts with other pull requests can't be checked",
        stale.score
    )));
    assert!(row(&html, 3668).contains(
        "<a href=\"#term-conflicts\">conflicts</a> with <code>upstream/main</code>, so it needs \
         a rebase"
    ));
    // A pair conflicts only when both of its pull requests merge cleanly
    // onto the revision, and each conflicting pair names its files.
    for conflict in &report.conflicts.pairs {
        let (a, b) = conflict.pair;
        assert!(a < b && !conflict.files.is_empty(), "{a} {b}");
        assert!(!report.conflicts.with_rev.contains(&a) && !report.conflicts.with_rev.contains(&b));
    }
    // A score with no votes or conflicts says so.
    let none = report
        .changes
        .iter()
        .find(|c| c.votes.total() == 0 && c.conflicts.is_empty() && !c.conflicts_with_rev)
        .unwrap();
    assert!(row(&html, none.number).contains("no votes or conflicts, over "));
    assert!(html.contains("<dt id=\"term-conflicts\">Conflicts</dt>"));
    // The text and the CSV show the same conflicts.
    let text = report::text(&report);
    assert!(text.contains("       conflicts with #3612, #3823, #4059\n"));
    assert!(text.contains("       conflicts with upstream/main\n"));
    assert!(text.contains(&format!(
        "; {} conflict with upstream/main, and {} pairs of the rest with each other",
        report.conflicts.with_rev.len(),
        report.conflicts.pairs.len()
    )));
    let csv = report::csv(&report);
    let header: Vec<&str> = csv.lines().next().unwrap().split(',').collect();
    let line = csv.lines().find(|l| l.contains(",3724,")).unwrap();
    let at = |name: &str| header.iter().position(|h| *h == name).unwrap();
    assert_eq!(header[at("conflicts") + 1], "conflicts_with_rev");
    assert!(line.contains("\"#3612, #3823, #4059\",no,"), "{line}");
    let _ = at("score");
    assert!(html.contains(
        "ordered by score: (1 + votes)^2 x (1 + conflicts) x (1 + copies replaced) / review \
         hours. One is added to each count"
    ));

    // Without the conflicts factor, #3724 is lower in its lane, and its
    // score no longer mentions conflicts.
    let text = ranked("[rank]\nvotes = 2\nconflicts = 0\nreplaced = 1\nhours = 1\n");
    let (without, views) = built_from(&[], &text);
    let unweighted = without.change(3724).unwrap();
    assert_eq!(
        unweighted.score,
        ((1 + votes) as f64).powi(2) / fused.size.hours.max(order::MIN_HOURS)
    );
    assert!(
        unweighted.rank > fused.rank,
        "{} {}",
        unweighted.rank,
        fused.rank
    );
    let html = report::html(&without, &views).unwrap();
    assert!(!row(&html, 3724).contains("conflicts) over"));
    assert!(html.contains(
        "ordered by score: (1 + votes)^2 x (1 + conflicts)^0 x (1 + copies replaced) / review \
         hours."
    ));

    // With review time as the only factor, the score mentions only that.
    let text = ranked("[rank]\nvotes = 0\nconflicts = 0\nreplaced = 0\nhours = 1\n");
    let (timed, views) = built_from(&[], &text);
    let html = report::html(&timed, &views).unwrap();
    let quick = timed.change(3724).unwrap();
    assert_eq!(quick.score, 1.0 / quick.size.hours);
    assert!(row(&html, 3724).contains(&format!(
        "<small>score {:.0}: 3 min of review</small>",
        quick.score
    )));
}

/// Candle's config with its `[rank]` section replaced by `rank`.
fn ranked(rank: &str) -> String {
    let config = without_fixes_first();
    let at = "[rank]\nvotes = 2\nconflicts = 1\nreplaced = 1\nhours = 1\n";
    assert!(config.contains(at), "the target's [rank] isn't {at:?}");
    config.replace(at, rank)
}

#[test]
fn every_format_shows_the_end_points_whose_code_uses_what_a_change_edits() {
    let (report, views) = views();
    let reached = |number: u64, kind: &str| -> Vec<String> {
        report.change(number).unwrap().reach[kind].reached.clone()
    };
    // #3082 changes the ONNX evaluator, which the ONNX examples and
    // silero-vad call.
    assert_eq!(
        reached(3082, "examples"),
        [
            "candle-examples/examples/onnx",
            "candle-examples/examples/onnx-llm",
            "candle-examples/examples/onnx_basics.rs",
            "candle-examples/examples/silero-vad",
        ]
    );
    // #3666 changes a model's RoPE. That model counts as edited, not
    // reached, and the MoE model built on its attention is reached.
    let rope = report.change(3666).unwrap();
    assert_eq!(
        rope.reach["models"].edited,
        ["candle-transformers/src/models/quantized_qwen3.rs"]
    );
    assert_eq!(
        reached(3666, "models"),
        ["candle-transformers/src/models/quantized_qwen3_moe.rs"]
    );
    let radius = report.graph.of(3666).unwrap();
    let way: Vec<(&str, &str)> =
        radius.reached["models"]["candle-transformers/src/models/quantized_qwen3_moe.rs"]
            .iter()
            .map(|&i| {
                let step = &report.graph.steps[i];
                (step.file.as_str(), step.item.as_str())
            })
            .collect();
    assert_eq!(
        way,
        [
            (
                "candle-transformers/src/models/quantized_qwen3.rs",
                "RotaryEmbedding::apply"
            ),
            (
                "candle-transformers/src/models/quantized_qwen3_moe.rs",
                "QuantizedAttention::forward"
            ),
        ]
    );
    // #3613 changes shared code: a layer norm that most models use, some
    // through the wrapper that traces it (bert uses
    // `with_tracing::LayerNorm`).
    assert_eq!(reached(3613, "models").len(), 90);
    assert!(
        reached(3613, "models").contains(&"candle-transformers/src/models/bert.rs".to_string())
    );
    assert!(
        report.change(3613).unwrap().reach["models"]
            .edited
            .is_empty()
    );
    // Changes only to docs or to a model's own files reach nothing.
    let reaching = report
        .changes
        .iter()
        .filter(|c| c.reach.values().any(|t| !t.reached.is_empty()))
        .count();
    assert_eq!(reaching, 33);
    assert_eq!(report.graph.items, 11180);

    // Each format shows the blast radius: for each kind, how many of its
    // end points are edited or reached.
    let models = report.endpoints["models"];
    let examples = report.endpoints["examples"];
    let radius = format!("examples 2/{examples}, models 2/{models}");
    let text = report::text(&report);
    assert!(
        text.contains(&format!("       blast radius: {radius}\n")),
        "{text}"
    );
    assert!(text.contains("code graph: 11180 items in 635 files, "));
    let csv = report::csv(&report);
    let mut lines = csv.lines();
    let header = fields(lines.next().unwrap());
    let at = |name: &str| header.iter().position(|h| h == name).unwrap();
    let record = lines
        .map(fields)
        .find(|r| r[at("number")] == "3666")
        .unwrap();
    assert_eq!(record[at("radius")], radius);
    let html = report::html(&report, &views).unwrap();
    assert!(row(&html, 3666).contains(&format!(
        "<small class=\"note\"><a href=\"#tab=reach&amp;pr=3666\">blast radius</a>: {radius}</small>"
    )));
    // A change that reaches nothing shows no blast radius.
    assert!(!row(&html, 3458).contains("blast radius"));
    assert!(html.contains("from a graph of the 11180 items in the code at the revision"));

    // The reach map's data marks each end point in the radius with its
    // chain of items, as indexes into the view's lists.
    let pr = &views.prs[&3666];
    assert_eq!(pr.radius.len(), 3);
    let (point, way) = pr
        .radius
        .iter()
        .find(|(e, _)| {
            views.endpoints[*e] == "candle-transformers/src/models/quantized_qwen3_moe.rs"
        })
        .unwrap();
    assert_eq!(
        views.endpoints[*point],
        "candle-transformers/src/models/quantized_qwen3_moe.rs"
    );
    let items: Vec<&str> = way.iter().map(|&i| views.items[i].1.as_str()).collect();
    assert_eq!(
        items,
        ["RotaryEmbedding::apply", "QuantizedAttention::forward"]
    );
    assert!(pr.reach["models"].reached.is_empty());
}

#[test]
fn the_blast_radius_covers_only_the_code_the_report_shows() {
    let config = candle_config();
    // A change that only reaches end points of a kind isn't listed as
    // adding or editing any of them.
    let (report, _) = views();
    let csv = report::csv(&report);
    let mut lines = csv.lines();
    let header = fields(lines.next().unwrap());
    let at = |name: &str| header.iter().position(|h| h == name).unwrap();
    let layer_norm = lines
        .map(fields)
        .find(|r| r[at("number")] == "3613")
        .unwrap();
    assert!(
        !layer_norm[at("reach")].contains("models"),
        "{layer_norm:?}"
    );
    assert!(layer_norm[at("radius")].contains("models 90/"));

    // A pull request whose head has moved since the snapshot has no
    // radius, since its graph would describe code the snapshot doesn't
    // show.
    let (moved, views) = built_moving(&[], &config, |_, _| {}, &[3666]);
    let change = moved.change(3666).unwrap();
    assert!(change.reach.values().all(|t| t.reached.is_empty()));
    assert!(moved.graph.of(3666).is_none());
    assert!(views.prs[&3666].radius.is_empty());
    let html = report::html(&moved, &views).unwrap();
    assert!(!row(&html, 3666).contains("blast radius"));

    // An end point the revision no longer has isn't counted in the radius,
    // though the change still edits it.
    let (gone, _) = built_editing(&[], &config, |items, _| {
        let item = items.iter_mut().find(|i| i.number == 3666).unwrap();
        item.change.as_mut().unwrap().files.push(ChangedFile {
            path: "candle-transformers/src/models/gone_model.rs".into(),
            status: FileStatus::Modified,
            additions: 1,
            deletions: 1,
        });
    });
    let change = gone.change(3666).unwrap();
    assert_eq!(change.reach["models"].edited.len(), 2);
    let models = gone.endpoints["models"];
    let csv = report::csv(&gone);
    let record = csv
        .lines()
        .skip(1)
        .map(fields)
        .find(|r| r[at("number")] == "3666")
        .unwrap();
    assert_eq!(
        record[at("radius")],
        format!("examples 2/111, models 2/{models}")
    );

    // When the code graph couldn't be built, the report says so rather
    // than showing an empty graph.
    let (failed, views) = built_editing(&[], &config, |_, git| {
        git.graph = CodeGraph::failed("no blobs".into());
    });
    assert!(!report::text(&failed).contains("code graph:"));
    assert!(
        failed
            .warnings
            .contains(&"the code graph wasn't built, so reach is by file: no blobs".to_string())
    );
    let html = report::html(&failed, &views).unwrap();
    let glossary = part(&html, "<dt id=\"term-reach\">");
    assert!(
        glossary.contains("not built for this report, so no end points are reached through code.")
    );
    assert!(!html.contains("from a graph of the 0 items"));
}

#[test]
fn copies_replaced_raise_a_score_and_each_format_shows_them() {
    // No pull request in the fixtures replaces copies, so #3666 is given
    // two cuts of RoPE copies.
    let rope = FamilyRef {
        piece: "RotaryEmbedding".into(),
        name: "RotaryEmbedding::new".into(),
        copies: 30,
        shared: Vec::new(),
    };
    // A cut of the 30-copy family's copy in `file`, at its line.
    let cut = |repeats: &Repeats, file: &str, left| {
        let file = format!("candle-transformers/src/models/{file}");
        let start = (repeats.families())
            .filter(|f| f.name() == rope.name && f.copies.len() == rope.copies)
            .flat_map(|f| &f.copies)
            .find(|c| c.file == file)
            .unwrap()
            .start;
        Cut {
            file,
            item: "RotaryEmbedding::new".into(),
            start,
            lines: 20,
            left,
        }
    };
    let replacing = |text: &str| {
        built_editing(&[], text, |_, git| {
            let cuts = vec![
                cut(&git.repeats, "gemma.rs", 0),
                cut(&git.repeats, "gemma2.rs", 3),
            ];
            git.repeats.changes.push(ChangeCopies {
                number: 3666,
                adds: Vec::new(),
                replaces: vec![Replaced {
                    family: rope.clone(),
                    cuts,
                    count: 2,
                }],
            });
        })
    };
    let (plain, _) = views();
    let before = plain.change(3666).unwrap();
    let (report, views) = replacing(&candle_config());
    let change = report.change(3666).unwrap();
    assert_eq!(change.replaced, 2);
    // The cuts are copies in the 30-copy family, not in the 3-copy family
    // that has the same name.
    let families = &report.repeats.pieces[3].families;
    assert_eq!(
        families[0].replacing,
        [Counted {
            number: 3666,
            count: 2
        }]
    );
    assert!(families[1..].iter().all(|f| f.replacing.is_empty()));
    // The score is (1 + 2) times the score without them.
    assert!((change.score / before.score - 3.0).abs() < 1e-12);
    assert!(
        change.rank <= before.rank,
        "{} {}",
        change.rank,
        before.rank
    );
    // Without the edit, none replaces copies: #3684, for example, moves
    // from_gguf into from_source within one file, which replaces nothing.
    assert!(plain.changes.iter().all(|c| c.replaced == 0));

    let html = report::html(&report, &views).unwrap();
    let place = row(&html, 3666);
    assert!(place.contains("(1 + 2 copies replaced) over "), "{place}");
    assert!(place.contains(
        "<details><summary>replaces <a href=\"#term-copies-replaced\">2 copies</a> of repeated \
         code</summary><ul><li><a href=\"#repeat-RotaryEmbedding\"><code>RotaryEmbedding::new\
         </code></a>: 2 of 30 copies; <code>RotaryEmbedding::new</code> in \
         <code>candle-transformers/src/models/gemma.rs</code> removed, \
         <code>RotaryEmbedding::new</code> in <code>candle-transformers/src/models/gemma2.rs</code> \
         cut from 20 lines to 3</li></ul></details>"
    ));
    assert!(html.contains("open pull requests edit 13 families.</span>"));
    assert!(html.contains(
        "</span> Of the open pull requests, 1 replaces copies of repeated code, and 6 copy \
         <a href=\"#check-copies-code\">code from other files</a>.</p>"
    ));
    assert!(html.contains("<dt id=\"term-copies-replaced\">Copies replaced</dt>"));
    // The piece lists it among the pull requests that replace its copies.
    let piece = part(&html, "<h3 id=\"repeat-RotaryEmbedding\">");
    assert!(piece.contains("3 open pull requests add 6 copies, and 1 replaces 2 copies.</p>"));
    assert!(piece.contains(&format!(
        "<div>add 2 copies: {}, {}</div><div>replace 2 copies: {} (2)</div>",
        link(3458),
        link(4110),
        link(3666)
    )));
    let text = report::text(&report);
    assert!(
        text.contains(
            "       replaces 2 copies of repeated code: RotaryEmbedding::new (2 of 30)\n"
        )
    );
    let csv = report::csv(&report);
    let mut lines = csv.lines();
    let header = fields(lines.next().unwrap());
    let at = |name: &str| header.iter().position(|h| h == name).unwrap();
    let records: Vec<Vec<String>> = lines.map(fields).collect();
    for record in &records {
        let replaced = if record[at("number")] == "3666" {
            "2"
        } else {
            "0"
        };
        assert_eq!(record[at("replaced")], replaced, "{record:?}");
    }
    assert_eq!(records.len(), 46);

    // With an exponent of 0, the copies don't count, and the score doesn't
    // mention them.
    let (unweighted, views) = replacing(&ranked(
        "[rank]\nvotes = 2\nconflicts = 1\nreplaced = 0\nhours = 1\n",
    ));
    assert_eq!(unweighted.change(3666).unwrap().score, before.score);
    let html = report::html(&unweighted, &views).unwrap();
    assert!(!row(&html, 3666).contains("copies replaced"));
    assert!(html.contains("x (1 + copies replaced)^0 / review hours."));
}

#[test]
fn a_consolidation_relates_to_the_pull_requests_that_copy_its_code() {
    // #3666 replaces two copies of RoPE's 30-copy constructor family, as in
    // the test above, and #3668 adds a shared version of it in candle-nn,
    // without touching a model.
    let (report, views) = built_editing(&[], &candle_config(), |_, git| {
        let family = (git.repeats.families())
            .find(|f| f.name() == "RotaryEmbedding::new" && f.copies.len() == 30)
            .unwrap();
        let rope = FamilyRef {
            piece: "RotaryEmbedding".into(),
            name: family.name().to_string(),
            copies: 30,
            shared: Vec::new(),
        };
        let copy = |file: &str| {
            (family.copies.iter())
                .find(|c| c.file == format!("candle-transformers/src/models/{file}"))
                .unwrap()
                .clone()
        };
        let cut = |file: &str| {
            let copy = copy(file);
            Cut {
                file: copy.file,
                item: copy.item,
                start: copy.start,
                lines: 20,
                left: 0,
            }
        };
        let replaces = vec![Replaced {
            family: rope.clone(),
            cuts: vec![cut("gemma.rs"), cut("gemma2.rs")],
            count: 2,
        }];
        let shared = Added {
            file: "candle-nn/src/rotary_emb.rs".into(),
            item: "RotaryEmbedding::new".into(),
            start: 10,
            end: 30,
            like: copy("gemma.rs"),
            family: Some(rope),
            outside: true,
            shares: true,
        };
        git.repeats.changes.extend([
            ChangeCopies {
                number: 3666,
                adds: Vec::new(),
                replaces,
            },
            ChangeCopies {
                number: 3668,
                adds: vec![shared],
                replaces: Vec::new(),
            },
        ]);
        git.repeats.changes.sort_by_key(|c| c.number);
    });
    let rope = &report.repeats.pieces[3].families[0];
    assert_eq!(rope.changes, [3236, 3458, 3520]);
    assert_eq!(
        rope.sharing,
        [Counted {
            number: 3668,
            count: 1
        }]
    );
    // A shared version isn't one more copy.
    assert!(rope.adding.iter().all(|c| c.number != 3668));
    // Nor does it fail the copies-code check, though no model calls it yet.
    let checks = &report.change(3668).unwrap().checks;
    assert!(
        checks.iter().all(|c| c.name() != "copies-code"),
        "{checks:?}"
    );

    // Each consolidation relates to the pull requests that edit or add
    // copies of the family, and they to it.
    let relations = Relations::new(&report);
    let consolidates = |a: u64, b: u64| -> Vec<(String, usize, usize, bool, usize)> {
        (relations.between(a, b).iter())
            .filter_map(|r| match r {
                Relation::Consolidates { families } => Some(families),
                _ => None,
            })
            .flatten()
            .map(|f| (f.family.clone(), f.replaced, f.shared, f.edits, f.adds))
            .collect()
    };
    let new = "RotaryEmbedding::new".to_string();
    assert_eq!(consolidates(3666, 3458), [(new.clone(), 2, 0, true, 1)]);
    assert_eq!(consolidates(3666, 4110), [(new.clone(), 2, 0, false, 1)]);
    assert_eq!(consolidates(3668, 3236), [(new.clone(), 0, 1, true, 0)]);
    // Two consolidations of one family don't consolidate each other.
    assert!(consolidates(3666, 3668).is_empty());
    assert!(consolidates(3668, 3666).is_empty());
    assert!(
        relations
            .between(3458, 3666)
            .iter()
            .any(|r| matches!(r, Relation::ConsolidatedBy { .. }))
    );
    // #3668 shares no item with the model files it would absorb, so it
    // relates to #3236 by this alone.
    assert_eq!(
        (relations.between(3668, 3236).iter())
            .map(Relation::kind)
            .collect::<Vec<_>>(),
        ["consolidates"]
    );

    let text = report::related_text(&Related::new(&report, &relations, &[3666], None), &report);
    assert!(
        text.contains(
            "\n      copies code this consolidates: RotaryEmbedding::new (this replaces 2 of 30; \
             it edits a copy and adds 1 copy)\n"
        ),
        "{text}"
    );
    assert!(text.contains(" copy code it consolidates"), "{text}");
    let text = report::related_text(&Related::new(&report, &relations, &[3236], None), &report);
    assert!(
        text.contains(
            "\n      consolidates code this copies: RotaryEmbedding::new (it adds a shared \
             version; this edits a copy)\n"
        ),
        "{text}"
    );
    assert!(text.contains(" consolidate code it copies"), "{text}");

    // The family lists the shared version beside the other pull requests.
    let html = report::html(&report, &views).unwrap();
    let piece = part(&html, "<h3 id=\"repeat-RotaryEmbedding\">");
    assert!(piece.contains(&format!(
        "<div>replace 2 copies: {} (2)</div><div>add 1 shared version: {}</div>",
        link(3666),
        link(3668)
    )));
    assert!(piece.contains(
        "3 open pull requests add 6 copies, 1 replaces 2 copies, and 1 adds 1 shared version.</p>"
    ));
}

#[test]
fn a_short_commit_hash_is_shown_in_full() {
    let (mut report, views) = views();
    assert_eq!(report.short_commit(), &report.commit[..12]);
    report.commit = "e91e465".into();
    assert_eq!(report.short_commit(), "e91e465");
    assert!(report::text(&report).starts_with(
        "huggingface/candle: 46 pull requests, compared with upstream/main (e91e465)\n"
    ));
    assert!(
        report::html(&report, &views)
            .unwrap()
            .contains("(<code>e91e465</code>)")
    );
}

// The views.

/// The overlap view of exactly `members`.
fn overlap<'a>(views: &'a Views, members: &[u64]) -> &'a views::Overlap {
    views
        .overlaps
        .iter()
        .find(|o| o.members == members)
        .unwrap_or_else(|| panic!("no overlap of {members:?}"))
}

fn paths(region: &views::Region) -> Vec<&str> {
    region.files.iter().map(|f| f.path.as_str()).collect()
}

#[test]
fn the_3668_stack_shows_four_bases_and_its_own_commits() {
    let (_, views) = views();
    let group = views
        .graph
        .groups
        .iter()
        .find(|g| g.nodes.iter().any(|n| n.id == "pr-3668"))
        .unwrap();
    let mut bases: Vec<(&str, Option<&str>)> = group
        .edges
        .iter()
        .filter(|e| e.to == "pr-3668" && e.kind == EdgeKind::Stacked)
        .map(|e| (e.from.as_str(), e.label.as_deref()))
        .collect();
    bases.sort_unstable();
    assert_eq!(
        bases,
        ["pr-3664", "pr-3665", "pr-3666", "pr-3667"].map(|b| (b, Some("+8 commits")))
    );
    // The bases and the head are shown, not folded.
    for id in ["pr-3664", "pr-3665", "pr-3666", "pr-3667", "pr-3668"] {
        let node = group.nodes.iter().find(|n| n.id == id).unwrap();
        assert_eq!(node.fold, None, "{id}");
    }
    // #3684 is stacked on #3682.
    let edges: Vec<&Edge> = views.graph.groups.iter().flat_map(|g| &g.edges).collect();
    assert!(edges.iter().any(|e| e.from == "pr-3682"
        && e.to == "pr-3684"
        && e.kind == EdgeKind::Stacked
        && e.label.as_deref() == Some("+6 commits")));

    // In the tree, #3668 sits under #3667, the last of its bases to be
    // reviewed, and is marked "also on" the other three.
    let standard = views
        .tree
        .iter()
        .find(|t| t.lane == Some(Lane::Standard))
        .unwrap();
    let find = |number: u64| -> Option<(u64, Vec<u64>)> {
        fn under(node: &TreeNode, number: u64) -> Option<(u64, Vec<u64>)> {
            for child in &node.children {
                if child.number == Some(number) {
                    return Some((node.number?, child.also_on.clone()));
                }
                if let Some(found) = under(child, number) {
                    return Some(found);
                }
            }
            None
        }
        under(standard, number)
    };
    assert_eq!(find(3668), Some((3667, vec![3664, 3665, 3666])));
    assert_eq!(find(3684), Some((3682, vec![])));
}

#[test]
fn the_conv_transpose1d_pair_is_a_two_set_venn_closing_one_issue() {
    let (_, views) = views();
    let pair = overlap(&views, &[4079, 4082]);
    assert!(pair.venn());
    assert_eq!(pair.circles.len(), 2);
    assert_eq!(
        paths(pair.region(&[4079, 4082]).unwrap()),
        [
            "candle-core/src/backprop.rs",
            "candle-core/src/cpu_backend/mod.rs",
            "candle-core/tests/conv_tests.rs"
        ]
    );
    assert_eq!(pair.fixes, [4064]);
    // The circles overlap, because the two pull requests change some of the
    // same files.
    let [a, b] = [pair.circles[0], pair.circles[1]];
    let d = ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt();
    assert!(d < a.r + b.r);
}

#[test]
fn the_packed_neon_gemm_and_the_cpu_series_are_a_venn_of_three_files() {
    let (_, views) = views();
    let pair = overlap(&views, &[3667, 3723]);
    assert!(pair.venn());
    assert_eq!(
        paths(pair.region(&[3667, 3723]).unwrap()),
        [
            "candle-core/src/quantized/mod.rs",
            "candle-core/src/quantized/neon.rs",
            "candle-core/src/utils.rs"
        ]
    );
}

#[test]
fn the_fused_backward_cluster_is_an_upset_plot_without_the_backend_prs() {
    let (_, views) = views();
    let fused = overlap(&views, &[3526, 3613, 3724, 3823, 4059]);
    assert!(!fused.venn());
    assert!(fused.circles.is_empty());
    // The first intersection is ops.rs, which every member changes; the
    // backend pull requests that also change it are not members.
    assert_eq!(fused.regions[0].members, [0, 1, 2, 3, 4]);
    assert_eq!(paths(&fused.regions[0]), ["candle-nn/src/ops.rs"]);
    for backend in [3379, 3424, 3801] {
        assert!(!fused.members.contains(&backend));
    }
    assert_eq!(
        (fused.shown, fused.folded.as_deref()),
        (fused.regions.len(), None)
    );
}

#[test]
fn the_folded_backlog_fits_one_screen_and_every_pr_can_be_reached() {
    let (report, views) = views();
    let mut all: Vec<u64> = report.changes.iter().map(|c| c.number).collect();
    all.sort_unstable();

    // The graph's shown groups fit the node limit, and every pull request
    // is either a node in a group or counted among those with no edges.
    let graph = &views.graph;
    let shown: usize = graph.groups[..graph.shown]
        .iter()
        .map(|g| g.visible())
        .sum();
    assert!(shown <= views::GRAPH_NODES, "{shown}");
    let mut reached: Vec<u64> = Vec::new();
    for group in &graph.groups {
        for node in &group.nodes {
            if let Some(fold) = &node.fold {
                let fold = group.folds.iter().find(|f| &f.id == fold).unwrap();
                assert!(fold.hides.contains(&node.id));
            }
            if !node.issue {
                reached.push(node.number);
            }
        }
    }
    reached.sort_unstable();
    reached.dedup();
    assert_eq!(reached.len() + graph.independent, all.len());

    // The tree's visible rows fit the same limit, and it contains every
    // pull request exactly once.
    let rows: usize = views.tree.iter().map(TreeNode::visible).sum();
    assert!(rows <= views::GRAPH_NODES, "{rows}");
    let mut numbers: Vec<u64> = views.tree.iter().flat_map(TreeNode::numbers).collect();
    numbers.sort_unstable();
    assert_eq!(numbers, all);

    // The reach map contains every end point of the base tree exactly once.
    fn leaves(node: &views::CodeNode, out: &mut Vec<String>) {
        out.extend(node.path.clone());
        for child in &node.children {
            leaves(child, out);
        }
    }
    let mut endpoints = Vec::new();
    for node in &views.code {
        leaves(node, &mut endpoints);
    }
    let count = endpoints.len();
    endpoints.sort();
    endpoints.dedup();
    assert_eq!(endpoints.len(), count);
    assert_eq!(count, report.endpoints.values().sum::<usize>());
}

#[test]
fn the_page_contains_the_views_data_and_script() {
    let (report, views) = views();
    let html = report::html(&report, &views).unwrap();
    let start = "<script type=\"application/json\" id=\"views-data\">";
    let data = &html[html.find(start).unwrap() + start.len()..];
    let data = &data[..data.find("</script>").unwrap()];
    let parsed: serde_json::Value = serde_json::from_str(data).unwrap();
    assert_eq!(parsed["prs"]["3668"]["lane"], "standard");
    for tab in ["graph", "duplicates", "stacks", "reach"] {
        assert!(html.contains(&format!(
            "<div id=\"app-{tab}\" class=\"app\" hidden></div>"
        )));
    }
    // The script is the last element of the page, and contains no
    // `</script>` of its own.
    let script = &html[html.rfind("<script>").unwrap()..];
    assert_eq!(script.matches("</script>").count(), 1);
    assert!(script.ends_with("</script>\n</body>\n</html>\n"));
}

/// The topics of a change in the report.
fn topics_of(report: &Report, number: u64) -> Vec<&str> {
    let change = report
        .change(number)
        .unwrap_or_else(|| panic!("no #{number}"));
    change.topics.iter().map(|t| t.name.as_str()).collect()
}

#[test]
fn topics_come_from_the_rules_of_the_target() {
    let report = report();
    assert!(topics_of(&report, 3458).contains(&"add-model"));
    for number in [3526, 3613, 3724, 3823, 4059, 4079, 4082] {
        assert!(
            topics_of(&report, number).contains(&"core-training"),
            "#{number}"
        );
    }
    assert!(topics_of(&report, 4137).contains(&"dependencies"));
    assert!(!topics_of(&report, 3458).contains(&"core-training"));
    // Issue #2168, "No backward pass for `RmsNorm` ...", which #3526 fixes,
    // has the topic too.
    let rms = report.issues.iter().find(|i| i.number == 2168).unwrap();
    assert!(rms.topics.contains(&"core-training".to_string()));
    // Issue #344 asks for a GPU backend, not a model, so it has the
    // gpu-backends topic and not add-model.
    let wgpu = report.issues.iter().find(|i| i.number == 344).unwrap();
    assert!(wgpu.topics.contains(&"gpu-backends".to_string()));
    assert!(!wgpu.topics.contains(&"add-model".to_string()));
    // Pull requests are counted per topic (the page lists the largest
    // first), and only topics with at least one pull request or issue are
    // listed.
    let core = report
        .topics
        .iter()
        .find(|t| t.name == "core-training")
        .unwrap();
    let expected = report
        .changes
        .iter()
        .filter(|c| c.has_topic("core-training"))
        .count();
    assert_eq!(core.changes, expected);
    assert!(report.topics.iter().all(|t| t.changes + t.issues > 0));
}

#[test]
fn a_subtopic_covers_part_of_its_topic_and_implies_it() {
    let (report, views) = views();
    let has = |number: u64, name: &str| topics_of(&report, number).contains(&name);
    // KV caches and RoPE, by title.
    for number in [3665, 3684, 3768, 4113] {
        assert!(has(number, "model-abstraction/kv-cache"), "#{number}");
    }
    for number in [3520, 3612, 3666] {
        assert!(has(number, "model-abstraction/rope"), "#{number}");
    }
    // Speculative decoding is found from the description, since no title
    // mentions it.
    for number in [3236, 3768, 4113] {
        assert!(
            has(number, "model-abstraction/speculative-decoding"),
            "#{number}"
        );
    }
    assert!(!has(3665, "model-abstraction/speculative-decoding"));
    // Adding a missing backward pass fixes wrong gradients.
    for number in [3613, 3724, 4059, 4079, 4082] {
        assert!(has(number, "core-training/gradients"), "#{number}");
    }
    // A new op that comes with its own backward pass isn't a fix.
    assert!(!has(4060, "core-training/gradients"));
    // Floating-point accuracy: RoPE tables in f32, an op computed in f32.
    for number in [3520, 4060] {
        assert!(has(number, "numerics"), "#{number}");
    }
    assert!(!has(3665, "numerics"));
    // A change with a subtopic also has its topic, and in the counts each
    // topic is followed by its subtopics.
    for change in &report.changes {
        for tag in &change.topics {
            if let Some(parent) = topics::parent(&tag.name) {
                assert!(change.has_topic(parent), "#{} {}", change.number, tag.name);
            }
        }
    }
    let names: Vec<&str> = report.topics.iter().map(|t| t.name.as_str()).collect();
    let at = |name: &str| names.iter().position(|n| *n == name).unwrap();
    assert_eq!(
        at("model-abstraction/kv-cache"),
        at("model-abstraction") + 1
    );
    assert!(at("model-abstraction/speculative-decoding") < at("model-bug"));

    // The page lists a subtopic under its topic by the part of its name
    // after the slash. A row shows only the subtopic, which implies the
    // topic, but the page's data gives both, so the filter finds it under
    // either.
    let html = report::html(&report, &views).unwrap();
    let table = &html[html.find("<table class=\"topics\">").unwrap()..];
    let table = &table[..table.find("</table>").unwrap()];
    let parent = table
        .find("data-topic=\"model-abstraction\">model-abstraction</a>")
        .unwrap();
    let sub = table
        .find(
            "<tr class=\"sub\"><th scope=\"row\"><a href=\"#tab=review&amp;\
             topic=model-abstraction/kv-cache\" data-topic=\"model-abstraction/kv-cache\">\
             kv-cache</a>",
        )
        .unwrap();
    assert!(parent < sub);
    assert!(
        !table[parent..sub].contains("<tr>"),
        "another topic between"
    );
    let kv = row(&html, 3665);
    let shown = &kv[kv.find("<small class=\"topics\">").unwrap()..];
    let shown: Vec<&str> = shown["<small class=\"topics\">".len()..shown.find("</small>").unwrap()]
        .split(", ")
        .collect();
    assert!(shown.contains(&"model-abstraction/kv-cache"));
    assert!(!shown.contains(&"model-abstraction"));
    let tags = &views.prs[&3665].topics;
    for name in ["model-abstraction", "model-abstraction/kv-cache"] {
        assert!(tags.iter().any(|t| t == name), "{name} in {tags:?}");
    }

    // Subtopics are ordered by count, not by name: a subtopic with a single
    // pull request is listed after the KV caches, though its name sorts
    // first.
    let (report, views) = built_with(
        &[],
        "[[topics.\"model-abstraction/a-few\"]]\ntitle = '(?i)pagedkvcache'",
    );
    assert_eq!(
        report
            .topics
            .iter()
            .find(|t| t.name == "model-abstraction/a-few")
            .unwrap()
            .changes,
        1
    );
    let html = report::html(&report, &views).unwrap();
    let few = html
        .find("data-topic=\"model-abstraction/a-few\">")
        .unwrap();
    let kv = html
        .find("data-topic=\"model-abstraction/kv-cache\">")
        .unwrap();
    assert!(kv < few);
}

/// The topics Candle's config gives an issue titled `title`, with no body,
/// files or types.
fn topics_of_title(title: &str) -> Vec<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let config = Config::load(&root.join("targets/huggingface-candle.toml")).unwrap();
    let listing =
        std::fs::read_to_string(root.join("tests/fixtures/huggingface-candle-tree.txt")).unwrap();
    let tree = Tree::from_files(listing.lines().filter(|line| !line.starts_with('#')));
    let classifier = Classifier::new(&config, tree).unwrap();
    let topics = Topics::new(&config, &classifier).unwrap();
    let fixture = Fixture::load(&root.join("tests/fixtures/huggingface-candle.json")).unwrap();
    let mut issue = fixture
        .items
        .into_iter()
        .find(|item| item.number == 344)
        .unwrap();
    issue.title = title.into();
    issue.body = String::new();
    topics.of(&issue, &[], &[])
}

#[test]
fn the_numerics_and_gradients_topics_skip_similar_titles() {
    let numerics = |title: &str| topics_of_title(title).contains(&"numerics".to_string());
    assert!(numerics("Mamba model is broken with `f16` precision"));
    assert!(numerics(
        "Binary cross entropy is numerically unstable for high logits"
    ));
    for title in [
        "Add mixed precision training example",
        "Add bf16 precision support",
        "Gate the unstable portable_simd feature",
        "Inference is slow",
    ] {
        assert!(!numerics(title), "{title}");
    }
    let gradients =
        |title: &str| topics_of_title(title).contains(&"core-training/gradients".to_string());
    assert!(gradients("Add backward pass for conv_transpose1d"));
    assert!(gradients("Add backward passes to the fused rms_norm op"));
    for title in [
        "Add gradient checkpointing",
        "Add a gelu op with forward and backward kernels",
    ] {
        assert!(!gradients(title), "{title}");
    }
}

#[test]
fn a_change_has_the_topics_of_the_issues_it_fixes() {
    // A topic whose rule matches only issues: #3526 fixes #2168, so it gets
    // the topic and records where it came from.
    let (report, views) = built_with(
        &[],
        "[[topics.rms-norm]]\nkind = \"issue\"\ntitle = 'RmsNorm'\n",
    );
    let rms = report.change(3526).unwrap();
    let tag = rms.topics.iter().find(|t| t.name == "rms-norm").unwrap();
    assert_eq!(tag.from, [2168]);
    assert_eq!(
        report
            .changes
            .iter()
            .filter(|c| c.has_topic("rms-norm"))
            .count(),
        1
    );
    let text = report::text(&report);
    assert!(text.contains("rms-norm (from #2168)"), "{text}");
    let topic = views.topics.iter().find(|t| t.name == "rms-norm").unwrap();
    assert_eq!((topic.changes, topic.issues), (1, 1));
    let nodes: Vec<&str> = topic.graph.groups[0]
        .nodes
        .iter()
        .map(|n| n.id.as_str())
        .collect();
    assert_eq!(nodes, ["issue-2168", "pr-3526"]);
    // An issue is also shown under the topics of the pull requests that
    // fix it: #344 asks for WebGPU, and #3379, the wgpu backend that fixes
    // it, has topics beyond that.
    let wgpu = report.issues.iter().find(|i| i.number == 344).unwrap();
    let shown = report.issue_topics(wgpu);
    let extra: Vec<&str> = topics_of(&report, 3379)
        .into_iter()
        .filter(|t| !wgpu.topics.iter().any(|own| own == t))
        .collect();
    assert!(!extra.is_empty());
    for name in &extra {
        assert!(shown.contains(name), "{name}");
        let topic = views.topics.iter().find(|t| t.name == *name).unwrap();
        let nodes = topic.graph.groups.iter().flat_map(|g| &g.nodes);
        assert!(nodes.clone().any(|n| n.issue && n.number == 344), "{name}");
    }
    // Every topic a change gets from an issue is one of that issue's
    // topics, and the issue lists the change among its fixes.
    for change in &report.changes {
        for topic in &change.topics {
            for issue in &topic.from {
                let fixed = report.issues.iter().find(|i| i.number == *issue).unwrap();
                assert!(
                    fixed.topics.contains(&topic.name),
                    "#{} {}",
                    change.number,
                    topic.name
                );
                assert!(fixed.fixed_by.iter().any(|(n, _)| *n == change.number));
            }
        }
    }
    let text = report::text(&report);
    assert!(
        text.contains("topics (pull requests, issues with a fix and unclaimed issues): "),
        "{text}"
    );
    let kv = report
        .topics
        .iter()
        .find(|t| t.name == "model-abstraction/kv-cache")
        .unwrap();
    assert!(text.contains(&format!(
        "model-abstraction/kv-cache {}, {} and {}",
        kv.changes, kv.issues, kv.unclaimed
    )));
}

#[test]
fn the_core_training_filter_limits_every_tab_to_its_work() {
    let (report, views) = views();
    let core = views
        .topics
        .iter()
        .find(|t| t.name == "core-training")
        .unwrap();
    let in_topic = |n: u64| {
        report
            .change(n)
            .is_some_and(|c| c.has_topic("core-training"))
    };
    // The work graph shows only the topic's pull requests, including the
    // fused cluster and the conv pair, and the issues they fix.
    let nodes: Vec<&views::Node> = core.graph.groups.iter().flat_map(|g| &g.nodes).collect();
    assert!(
        nodes
            .iter()
            .filter(|n| !n.issue)
            .all(|n| in_topic(n.number))
    );
    for number in [3526, 3613, 3724, 3823, 4059, 4079, 4082] {
        assert!(
            nodes.iter().any(|n| !n.issue && n.number == number),
            "#{number}"
        );
    }
    assert!(nodes.iter().any(|n| n.issue && n.number == 2168));
    let grouped = nodes.iter().filter(|n| !n.issue).count();
    assert_eq!(grouped + core.graph.independent, core.changes);
    // The tree contains each of the topic's pull requests exactly once,
    // and no others.
    let mut in_tree: Vec<u64> = core.tree.iter().flat_map(TreeNode::numbers).collect();
    in_tree.sort_unstable();
    let mut expected: Vec<u64> = report
        .changes
        .iter()
        .filter(|c| c.has_topic("core-training"))
        .map(|c| c.number)
        .collect();
    expected.sort_unstable();
    assert_eq!(in_tree, expected);
    // Each row's data, and each cluster, series and issue in the tables,
    // lists the topics it is shown under, for the page's filter.
    let html = report::html(&report, &views).unwrap();
    assert!(views.prs[&4082].topics.iter().any(|t| t == "core-training"));
    assert!(views.prs[&3458].topics.iter().any(|t| t == "add-model"));
    assert!(
        problem_of(&html, 2168).starts_with("<tbody class=\"problem\" data-topics=\"core-training")
    );
    let cluster = report.change(4079).unwrap().cluster.unwrap();
    let entry = format!("<h4 id=\"cluster-{}\">", cluster + 1);
    let before = &html[..html.find(&entry).unwrap()];
    let entry_start = before.rfind("<div class=\"entry\"").unwrap();
    assert!(before[entry_start..].contains("core-training"));
}

#[test]
fn the_page_opens_on_the_first_reviews_then_the_topics() {
    let (mut report, views) = views();
    // Add a topic that only issues have; it gets no bar beside its count
    // of 0.
    report.topics.push(TopicCount {
        name: "wishes".into(),
        changes: 0,
        issues: 2,
        unclaimed: 0,
    });
    let html = report::html(&report, &views).unwrap();
    // The page has these tabs, in this order, each with its own section.
    let nav = &html[html.find("<nav class=\"tabs\"").unwrap()..html.find("</nav>").unwrap()];
    let tabs: Vec<&str> = nav
        .split("<a href=\"#")
        .skip(1)
        .map(|a| &a[..a.find('"').unwrap()])
        .collect();
    assert_eq!(
        tabs,
        [
            "overview",
            "review",
            "together",
            "reach",
            "unclaimed",
            "may-close",
            "checks",
            "graph",
            "duplicates",
            "stacks",
            "issues",
            "dependencies",
            "repeats"
        ]
    );
    let mut at = 0;
    for tab in &tabs {
        let found = html
            .find(&format!("<section id=\"{tab}\" class=\"tab\">"))
            .unwrap();
        assert!(found > at, "{tab}");
        at = found;
    }
    // The overview starts with the first reviews of each lane, then counts
    // the topics, largest first, each linked to its review order; pull
    // requests with no topic are counted last.
    let overview = &html[html.find("<section id=\"overview\"").unwrap()
        ..html.find("<section id=\"review\"").unwrap()];
    assert!(overview.starts_with(
        "<section id=\"overview\" class=\"tab\">\n<h2 class=\"hide\">Overview</h2>\n\
         <div class=\"home\">\n<div class=\"first\">\n<h3>Review first</h3>"
    ));
    assert!(overview.find("<h3>Topics</h3>").unwrap() > overview.find("<h3>May close ").unwrap());
    // Each row gives a topic's name and its count of pull requests. The
    // count follows a bar, except for a topic that only issues have.
    let table = &overview[overview.find("<table class=\"topics\">").unwrap()..];
    let table = &table[..table.find("</table>").unwrap()];
    let rows: Vec<(&str, usize)> = table
        .split("<tr")
        .filter(|row| row.contains(" data-topic=\""))
        .map(|row| {
            let name = &row[row.find(" data-topic=\"").unwrap() + 13..];
            let name = &name[..name.find('"').unwrap()];
            let cell = &row[row.find("</th><td>").unwrap() + 9..];
            let cell = cell.find("</span>").map_or(cell, |end| &cell[end + 7..]);
            (name, cell[..cell.find('<').unwrap()].parse().unwrap())
        })
        .collect();
    assert_eq!(rows.len(), report.topics.len());
    assert!(rows.contains(&("wishes", 0)));
    assert!(overview.contains("data-topic=\"wishes\">wishes</a></th><td>0</td><td>2</td>"));
    // Topics are listed largest first, each followed by its subtopics,
    // also largest first.
    let top: Vec<usize> = rows
        .iter()
        .filter(|(name, _)| topics::parent(name).is_none())
        .map(|(_, count)| *count)
        .collect();
    assert!(top.windows(2).all(|w| w[0] >= w[1]), "{rows:?}");
    for pair in rows.windows(2) {
        let [(a, a_count), (b, b_count)] = pair else {
            unreachable!()
        };
        if let Some(parent) = topics::parent(b) {
            assert!(topics::parent(a).unwrap_or(a) == parent, "{rows:?}");
            if topics::parent(a).is_some() {
                assert!(a_count >= b_count, "{rows:?}");
            }
        }
    }
    assert!(rows.iter().any(|(name, _)| topics::parent(name).is_some()));
    assert!(
        overview.contains(
            "<a href=\"#tab=review&amp;topic=core-training\" data-topic=\"core-training\">"
        )
    );
    assert!(overview.contains(&format!(
        "<tr class=\"none\"><th scope=\"row\">no topic</th><td>{}</td>",
        report.no_topic.changes
    )));
    // The issues listed are those with fixes waiting to merge, and the page
    // says so. The overview counts them with the pull requests that fix
    // them, which are fewer than the links, since #4110 fixes three.
    assert!(html.contains("<h2>Issues with fixes waiting on merge: "));
    let fixing: std::collections::BTreeSet<u64> = report
        .issues
        .iter()
        .flat_map(|i| i.fixed_by.iter().map(|(n, _)| *n))
        .collect();
    let edges: usize = report.issues.iter().map(|i| i.fixed_by.len()).sum();
    assert!(fixing.len() < edges);
    assert!(overview.contains(&format!(
        "{} open issues</a> ({} problems) have a fix waiting on merge, in {} pull requests;",
        report.issues.len(),
        report.problems.len(),
        fixing.len()
    )));
    assert!(overview.contains(&format!(
        "<a href=\"#dependencies\">{} dependencies bumped</a>, 1 of them by several pull \
         requests</li>",
        report.bumped.len()
    )));
    // The page opens on how many pull requests are open.
    assert!(html.contains(&format!(
        "<strong>{} open pull requests</strong>: ",
        report.changes.len()
    )));
}

#[test]
fn an_issue_is_not_shown_under_another_issues_topic() {
    // #4110 fixes #1810 ("Vulkan support"), #3272 and #3985. A topic that
    // only #1810 has passes to #4110, but #4110 doesn't pass it on to the
    // other two issues.
    let (report, views) = built_with(
        &[],
        "[[topics.vulkan-wish]]\nkind = \"issue\"\ntitle = '^Vulkan support$'\n",
    );
    let tag = report
        .change(4110)
        .unwrap()
        .topics
        .iter()
        .find(|t| t.name == "vulkan-wish")
        .unwrap();
    assert_eq!(tag.from, [1810]);
    let shown = |number: u64| {
        let issue = report.issues.iter().find(|i| i.number == number).unwrap();
        report.issue_topics(issue).contains("vulkan-wish")
    };
    assert!(shown(1810));
    assert!(!shown(3272) && !shown(3985));
    let count = report
        .topics
        .iter()
        .find(|t| t.name == "vulkan-wish")
        .unwrap();
    assert_eq!((count.changes, count.issues), (1, 1));
    assert!(
        !views.issues[&3272]
            .topics
            .contains(&"vulkan-wish".to_string())
    );
    // The topic's work graph also shows only that issue, though #4110
    // fixes three.
    let topic = views
        .topics
        .iter()
        .find(|t| t.name == "vulkan-wish")
        .unwrap();
    let issues: Vec<u64> = topic
        .graph
        .groups
        .iter()
        .flat_map(|g| &g.nodes)
        .filter(|n| n.issue)
        .map(|n| n.number)
        .collect();
    assert_eq!(issues, [1810]);
    // The topics #4110 has of its own still pass to every issue it fixes.
    let issue = report.issues.iter().find(|i| i.number == 3272).unwrap();
    let passed: Vec<&str> = report
        .change(4110)
        .unwrap()
        .topics
        .iter()
        .filter(|t| t.from.is_empty() && !issue.topics.contains(&t.name))
        .map(|t| t.name.as_str())
        .collect();
    assert!(!passed.is_empty());
    for topic in passed {
        assert!(report.issue_topics(issue).contains(topic), "{topic}");
    }
}

#[test]
fn an_issue_shows_its_fixes_smallest_first_with_their_sizes() {
    let (report, views) = views();
    let html = report::html(&report, &views).unwrap();
    // Issue #3515, about stale flash-attention kernels, has three fixes.
    let problem = problem_of(&html, 3515);
    let fix = &problem[problem.find("<td class=\"fix\">").unwrap()..];
    let order: Vec<u64> = fix
        .split("<a href=\"#pr-")
        .skip(1)
        .map(|a| a[..a.find('"').unwrap()].parse().unwrap())
        .collect();
    let mut by_size = vec![3520, 3521, 3576];
    by_size.sort_by(|a, b| {
        let size = |n: u64| report.change(n).unwrap().size.effective;
        size(*a).total_cmp(&size(*b))
    });
    assert_eq!(order, by_size);
    assert!(fix.starts_with("<td class=\"fix\">\n<p><span class=\"tag\">smallest</span> "));
    for number in by_size {
        let change = report.change(number).unwrap();
        assert!(
            fix.contains(&format!("<small>{:.0} lines, ", change.size.effective)),
            "#{number}"
        );
    }
    // #3576 updates vendored kernels, which weigh 0, so its raw line counts
    // are shown to say how big it is.
    let vendored = report.change(3576).unwrap();
    assert_eq!(vendored.size.effective, 0.0);
    assert!(fix.contains(&format!(
        "0 lines, 1 min (+{} -{}: generated ",
        vendored.additions, vendored.deletions
    )));
    // #3520 changes only source, so its size is its line count and no raw
    // counts are added.
    let qwen = report.change(3520).unwrap();
    assert!(qwen.size.classes.keys().all(|c| *c == "source"));
    let note = &fix[fix.find("#pr-3520").unwrap()..];
    let note = &note[note.find("<small>").unwrap()..note.find("</small>").unwrap()];
    assert!(note.starts_with(&format!("<small>{:.0} lines, ", qwen.size.effective)));
    assert!(!note.contains("(+"), "{note}");
}

#[test]
fn issues_that_are_one_problem_are_grouped() {
    let (mut report, views) = views();
    // #4110 fixes three issues asking for Vulkan, which are one problem
    // because of the word their titles share.
    let vulkan = report.issues.iter().find(|i| i.number == 1810).unwrap();
    let problem = &report.problems[vulkan.problem];
    assert_eq!(problem.issues, [1810, 3272, 3985]);
    assert_eq!(problem.words, ["vulkan"]);
    assert_eq!(report.solves(4110).len(), 1);
    // Every other issue is a problem of its own here.
    assert_eq!(report.problems.len(), report.issues.len() - 2);
    let html = report::html(&report, &views).unwrap();
    // Problems with the most thumbs-up first: #344's 37, then Vulkan's 36.
    let thumbs = |p: &contribution_impact_ranking::problems::Problem| -> u64 {
        p.issues
            .iter()
            .map(|n| report.issues.iter().find(|i| i.number == *n).unwrap().votes)
            .sum()
    };
    let order: Vec<u64> = html
        .split("<p id=\"issue-")
        .skip(1)
        .map(|p| p[..p.find('"').unwrap()].parse().unwrap())
        .collect();
    let firsts: Vec<u64> = order
        .iter()
        .copied()
        .filter(|n| report.problems.iter().any(|p| p.issues[0] == *n))
        .collect();
    assert_eq!(firsts[..2], [344, 1810]);
    let in_order: Vec<u64> = firsts
        .iter()
        .map(|n| thumbs(report.problems.iter().find(|p| p.issues[0] == *n).unwrap()))
        .collect();
    assert!(in_order.windows(2).all(|w| w[0] >= w[1]), "{in_order:?}");
    let shown = problem_of(&html, 3272);
    // Each issue lists its topics, so that under a topic filter a problem
    // shows only its issues of that topic.
    for number in [1810, 3272, 3985] {
        let issue = report.issues.iter().find(|i| i.number == number).unwrap();
        let topics: Vec<&str> = report.issue_topics(issue).into_iter().collect();
        assert!(
            shown.contains(&format!(
                "<p id=\"issue-{number}\" data-issue-topics=\"{}\">",
                topics.join(" ")
            )),
            "#{number}"
        );
    }
    assert!(!shown.contains("data-weight"));
    assert!(shown.contains("These 3 issues are one problem: their titles mention \"vulkan\""));
    assert!(shown.contains("fixes 3 of this problem's issues"));
    // More thumbs-up move a problem up: #3515, with 50, comes first.
    report
        .issues
        .iter_mut()
        .find(|i| i.number == 3515)
        .unwrap()
        .votes = 50;
    let html = report::html(&report, &views).unwrap();
    assert!(
        html.split("<p id=\"issue-")
            .nth(1)
            .unwrap()
            .starts_with("3515\"")
    );
    // A pull request that solves two problems, and fixes several issues of
    // one of them, says both.
    let wgpu = report.issues.iter_mut().find(|i| i.number == 344).unwrap();
    wgpu.fixed_by
        .push((4110, contribution_impact_ranking::fixes::How::Body));
    let html = report::html(&report, &views).unwrap();
    let vulkan = problem_of(&html, 1810);
    let fix = &vulkan[vulkan.find("#pr-4110").unwrap()..];
    let note = &fix[..fix.find("</small>").unwrap()];
    assert!(
        note.ends_with(
            "solves 2 problems: this one and <a href=\"#issue-344\">#344</a>; fixes 3 of this \
             problem's issues"
        ),
        "{note}"
    );
    let text = report::text(&report);
    assert!(text.contains(&format!(
        "problems: {} issues in {} problems; 1 pull request solves more than one",
        report.issues.len(),
        report.problems.len()
    )));
}

#[test]
fn bumps_of_the_same_dependency_are_one_group() {
    let (report, views) = views();
    // #4036, from Dependabot, and #4137 both take minijinja from 2 to 3;
    // #4137 also changes the code that uses it.
    let minijinja = report
        .bumped
        .iter()
        .find(|b| b.name == "minijinja")
        .unwrap();
    // Dependencies bumped by several pull requests come first.
    assert_eq!(report.bumped[0].name, "minijinja");
    assert!(report.bumped.len() > 1);
    let mut numbers = minijinja.changes.clone();
    numbers.sort_unstable();
    assert_eq!(numbers, [4036, 4137]);
    for number in [4036, 4137] {
        let change = report.change(number).unwrap();
        let bump = change.bumps.iter().find(|b| b.name == "minijinja").unwrap();
        assert_eq!((bump.from.as_str(), bump.to.as_str()), ("2", "3"));
        assert_eq!(bump.now.as_deref(), Some("2"));
        assert_eq!(bump.manifests.len(), 2);
    }
    assert_eq!(report.change(4036).unwrap().beyond_manifests, 0);
    assert!(report.change(4137).unwrap().beyond_manifests > 0);
    let html = report::html(&report, &views).unwrap();
    let entry = part(&html, "<h4 id=\"dep-minijinja\">minijinja</h4>");
    let rows: Vec<&str> = entry.split("<tr>").skip(2).collect();
    assert_eq!(rows.len(), 2, "{entry}");
    let row_of = |n: u64| {
        *rows
            .iter()
            .find(|r| r.contains(&format!("#pr-{n}\"")))
            .unwrap()
    };
    assert!(row_of(4036).contains("<td>nothing</td>"));
    assert!(row_of(4137).contains(&format!(
        "<td>{} files</td>",
        report.change(4137).unwrap().beyond_manifests
    )));
    assert!(row_of(4036).contains("2 to 3 <small>in 2 manifests; upstream/main has 2</small>"));
    // Both bump it in the same two manifests, so they conflict.
    assert_eq!(
        report.bumped[0].conflicts,
        [
            "candle-examples/Cargo.toml",
            "candle-wasm-examples/chat-template/Cargo.toml"
        ]
    );
    assert!(entry.contains(
        "<p class=\"note\">They conflict: more than one bumps it in \
         <code>candle-examples/Cargo.toml</code>, \
         <code>candle-wasm-examples/chat-template/Cargo.toml</code>.</p>"
    ));
    // Each part of the tab shows its own count.
    assert!(html.contains("Bumped by several pull requests: <span class=\"shown\">"));
    let text = report::text(&report);
    assert!(
        text.contains("bumped by several: minijinja (#4036, #4137; conflict in 2 manifests)"),
        "{text}"
    );
    assert!(report::csv(&report).contains("minijinja 2 to 3 in 2 manifests (upstream/main has 2)"));
}

#[test]
fn bumps_in_different_manifests_are_said_not_to_conflict() {
    let (mut report, views) = views();
    report.bumped[0].conflicts.clear();
    let html = report::html(&report, &views).unwrap();
    let entry = part(&html, "<h4 id=\"dep-minijinja\">minijinja</h4>");
    assert!(
        entry.contains("<p class=\"note\">No conflict: each bumps it in a different manifest.</p>")
    );
    assert!(report::text(&report).contains("minijinja (#4036, #4137; no conflict)"));
}

#[test]
fn a_single_issue_is_described_in_the_singular() {
    let (mut report, views) = views();
    report.issues.retain(|i| i.number == 344);
    report.issues[0].problem = 0;
    report.problems = vec![contribution_impact_ranking::problems::Problem {
        issues: vec![344],
        words: Vec::new(),
    }];
    let html = report::html(&report, &views).unwrap();
    assert!(html.contains(
        "<p>In all, 1 issue is grouped into 1 problem, fixed by 1 pull request; 0 of these solve \
         more than one problem.</p>"
    ));
}

/// The pull requests in the first list on the overview after `heading`,
/// each with whether it is hidden until a topic filter shows it.
fn todo_list(html: &str, heading: &str) -> Vec<(u64, bool)> {
    let at = html.find(heading).unwrap_or_else(|| panic!("no {heading}"));
    let start = at + html[at..].find("<ul class=\"todo-list\"").unwrap();
    let end = start + html[start..].find("</ul>").unwrap();
    html[start..end]
        .split("<li")
        .skip(1)
        .filter(|li| !li.starts_with(" class=\"empty\""))
        .map(|li| {
            let n = &li[li.find("href=\"#pr-").unwrap() + 10..];
            let n: u64 = n[..n.find('"').unwrap()].parse().unwrap();
            (n, li[..li.find('>').unwrap()].ends_with(" hidden"))
        })
        .collect()
}

/// Checks a list from [`todo_list`]: it keeps the order of `all`, shows
/// the first `first` of `all` and hides the rest, and includes the first
/// `first` of every topic.
fn lists_the_first_of_each_topic(
    report: &Report,
    all: &[u64],
    listed: &[(u64, bool)],
    first: usize,
) {
    let shown: Vec<u64> = listed.iter().filter(|(_, h)| !h).map(|(n, _)| *n).collect();
    assert_eq!(shown, all.iter().copied().take(first).collect::<Vec<_>>());
    let numbers: Vec<u64> = listed.iter().map(|(n, _)| *n).collect();
    let mut place = all.iter().map(|n| numbers.iter().position(|m| m == n));
    let mut last = None;
    for at in place.by_ref().flatten() {
        assert!(Some(at) > last || last.is_none(), "out of order");
        last = Some(at);
    }
    for topic in &report.topics {
        let of_topic = all.iter().filter(|n| {
            report
                .change(**n)
                .unwrap()
                .topics
                .iter()
                .any(|t| t.name == topic.name)
        });
        for n in of_topic.take(first) {
            assert!(numbers.contains(n), "#{n} of {}", topic.name);
        }
    }
}

/// The changes that break any of `checks`, in review order.
fn breaking(report: &Report, checks: &[&str]) -> Vec<u64> {
    let mut changes: Vec<_> = report
        .changes
        .iter()
        .filter(|c| c.checks.iter().any(|k| checks.contains(&k.name())))
        .collect();
    changes.sort_by_key(|c| (c.lane, c.rank));
    changes.iter().map(|c| c.number).collect()
}

/// The pull requests that may close, strongest reason first, then in
/// review order.
fn closing(report: &Report) -> Vec<u64> {
    const REASONS: [&str; 4] = ["superseded", "duplicate", "abandoned", "unrequested"];
    let mut changes: Vec<_> = (report.changes.iter())
        .filter_map(|c| {
            let name = c.may_close.as_ref()?.name();
            Some((
                REASONS.iter().position(|r| *r == name),
                c.lane,
                c.rank,
                c.number,
            ))
        })
        .collect();
    changes.sort_unstable();
    changes.iter().map(|c| c.3).collect()
}

#[test]
fn the_overview_lists_the_first_reviews_and_whom_to_ask() {
    let (report, views) = views();
    let html = report::html(&report, &views).unwrap();
    let home =
        &html[html.find("<div class=\"home\">").unwrap()..html.find("<h3>Topics</h3>").unwrap()];
    // Each term the page uses has an id in the help, which is folded
    // before the overview.
    for term in [
        "lane",
        "place",
        "score",
        "reach",
        "blast-radius",
        "effective-lines",
        "tier",
        "types",
        "checks",
        "votes",
        "work-graph",
    ] {
        assert!(html.contains(&format!("<dt id=\"term-{term}\">")), "{term}");
    }
    let help = html.find("<details id=\"help\" class=\"help\">").unwrap();
    assert!(help < html.find("<section id=\"overview\"").unwrap());
    assert!(html.contains(&format!(
        "Review time assumes {:.0} an hour.",
        report.lines_per_hour
    )));
    // Each review lane's first three pull requests, in review order.
    for lane in Lane::REVIEW {
        let name = lane.name();
        let heading = format!(
            "<h4><a href=\"#lane-{name}\">{}{} lane</a>",
            name[..1].to_uppercase(),
            &name[1..]
        );
        let listed = todo_list(home, &heading);
        lists_the_first_of_each_topic(&report, &report.lanes[&lane], &listed, 3);
    }
    assert!(!home.contains("Waiting lane"));
    // Each says why it is there, with the same review time as its row.
    let data = rows_data(&html);
    let first = report.lanes[&Lane::Careful][0];
    let careful = &home[home.find("<a href=\"#lane-careful\">").unwrap()..];
    let entry = &careful[careful.find(&format!("href=\"#pr-{first}\"")).unwrap()..];
    let entry = &entry[..entry.find("</li>").unwrap()];
    let time = data["rows"][first.to_string()]["time"].as_str().unwrap();
    assert!(entry.contains(&format!(" &#xb7; {time}")), "{entry}");
    // The list of whom to ask to split their work is in review order, and
    // that of what may close is by reason, then in review order.
    let split = breaking(&report, &["too-large", "edits-others"]);
    let asked = todo_list(home, "<h3>Ask the authors to split ");
    lists_the_first_of_each_topic(&report, &split, &asked, 3);
    assert!(home.contains(&format!(
        "<span class=\"tally\" data-all=\"{}\"",
        split.len()
    )));
    let close = closing(&report);
    assert!(!close.is_empty());
    lists_the_first_of_each_topic(&report, &close, &todo_list(home, "<h3>May close "), 3);
    // #3458 breaks the too-large check, and adds Qwen3-Embedding while
    // editing Gemma 4.
    if split.iter().take(3).any(|n| *n == 3458) {
        assert!(home.contains("adds "));
    }
}

#[test]
fn a_tally_counts_each_topic() {
    let (report, views) = views();
    let html = report::html(&report, &views).unwrap();
    let close = closing(&report);
    let at = html.find("<h3>May close ").unwrap();
    let tally = &html[at + html[at..].find("data-by-topic=\"").unwrap() + 15..];
    let tally = &tally[..tally.find('"').unwrap()];
    for pair in tally.split(' ') {
        let (topic, count) = pair.rsplit_once('=').unwrap();
        let of_topic = close
            .iter()
            .filter(|n| {
                report
                    .change(**n)
                    .unwrap()
                    .topics
                    .iter()
                    .any(|t| t.name == topic)
            })
            .count();
        assert_eq!(count.parse::<usize>().unwrap(), of_topic, "{topic}");
    }
}

#[test]
fn each_row_says_why_it_is_at_its_place() {
    let (report, views) = views();
    let html = report::html(&report, &views).unwrap();
    // Every pull request has a row, which gives its place in its lane.
    let all = rows(&html);
    for change in &report.changes {
        let lane = report.lanes[&change.lane].len();
        assert!(
            all[&change.number].contains(&format!(
                "<dt>Place</dt><dd>{} of {lane} in the {} lane<small>",
                change.rank,
                change.lane.name()
            )),
            "#{}",
            change.number
        );
    }
    // #3379's score is (1 + its own 2 votes + #344's 37) squared, over its
    // review time.
    let rated = report.change(3379).unwrap();
    assert_eq!(rated.score, 40.0 * 40.0 / rated.size.hours);
    let shown = if rated.score < 9.95 {
        format!("{:.1}", rated.score)
    } else {
        format!("{:.0}", rated.score)
    };
    assert!(row(&html, 3379).contains(&format!(
        "<small>score {shown}: (1 + 39 votes)<sup>2</sup> over "
    )));
    // A medium-risk pull request says why it isn't low risk.
    for (number, why) in [
        (3458, "edits 2 end points"),
        (
            3664,
            "edits shared source; edits one of the backends, which other code runs on",
        ),
    ] {
        assert!(
            row(&html, number).contains(&format!("<b>M</b> medium</span>: {why}<small>")),
            "#{number}"
        );
    }
    assert!(
        report
            .changes
            .iter()
            .filter(|c| c.risk.tier == Tier::Medium)
            .all(|c| !c.risk.reasons.is_empty())
    );
    // #3668 comes after the bases that share its lane.
    let head = report.change(3668).unwrap();
    let bases: Vec<u64> = [3664, 3665, 3666, 3667]
        .into_iter()
        .filter(|n| report.change(*n).unwrap().lane == head.lane)
        .collect();
    assert!(!bases.is_empty());
    let after: Vec<String> = bases.iter().map(|n| link(*n)).collect();
    assert!(row(&html, 3668).contains(&format!(
        "; after {}, its base{}",
        after.join(", "),
        if bases.len() == 1 { "" } else { "s" }
    )));
    // The fused backward passes follow the first of them in their lane.
    let fused = [3526, 3613, 3724, 3823, 4059];
    let lane = report.change(4059).unwrap().lane;
    let first = fused
        .into_iter()
        .filter(|n| report.change(*n).unwrap().lane == lane)
        .min_by_key(|n| report.change(*n).unwrap().rank)
        .unwrap();
    for n in fused
        .into_iter()
        .filter(|n| report.change(*n).unwrap().lane == lane)
    {
        let says = format!("follows {}, the first of its ", link(first));
        assert_eq!(row(&html, n).contains(&says), n != first, "#{n}");
    }
}

#[test]
fn adding_an_end_point_and_editing_others_is_a_reason_to_split() {
    // #3458 breaks the too-large check, and also adds Qwen3-Embedding while
    // editing Gemma 4. With its too-large check removed by the test, the
    // edits-others check alone still makes it one to ask about.
    let (mut report, views) = views();
    let qwen3_embedding = report
        .changes
        .iter_mut()
        .find(|c| c.number == 3458)
        .unwrap();
    qwen3_embedding.checks.retain(|c| c.name() != "too-large");
    assert!(!qwen3_embedding.checks.is_empty());
    let html = report::html(&report, &views).unwrap();
    let split = breaking(&report, &["too-large", "edits-others"]);
    assert!(split.contains(&3458));
    let listed = todo_list(&html, "<h3>Ask the authors to split ");
    lists_the_first_of_each_topic(&report, &split, &listed, 3);
    assert!(html.contains(&format!(
        "<span class=\"tally\" data-all=\"{}\"",
        split.len()
    )));
}

#[test]
fn the_text_spells_names_from_the_source_in_ascii() {
    // A dependency name and a manifest path with non-ASCII characters, in
    // fields the text prints.
    let (mut report, _) = views();
    let change = report
        .changes
        .iter_mut()
        .find(|c| c.number == 3668)
        .unwrap();
    change.bumps.push(BumpReport {
        name: "caf\u{e9}".into(),
        from: "1".into(),
        to: "2".into(),
        now: None,
        manifests: vec!["d\u{e9}j\u{e0}/Cargo.toml".into()],
    });
    let text = report::text(&report);
    assert!(text.is_ascii());
    assert!(text.contains("caf? 1 to 2 in d?j?/Cargo.toml"), "{text}");
}

#[test]
fn a_stacked_change_shows_the_lines_of_its_own_commits() {
    // #3668 is stacked on four others. Given a dependency bump, it appears
    // in the dependencies tab, which shows the lines of its own commits.
    let (mut report, views) = views();
    let stack = report.stack(3668).unwrap().clone();
    let change = report
        .changes
        .iter_mut()
        .find(|c| c.number == 3668)
        .unwrap();
    assert!(change.own_commits);
    assert_ne!(change.additions, stack.additions);
    change.bumps.push(BumpReport {
        name: "rand".into(),
        from: "0.8".into(),
        to: "0.9".into(),
        now: None,
        manifests: vec!["Cargo.toml".into()],
    });
    report.bumped.push(BumpedDependency {
        name: "rand".into(),
        changes: vec![3668],
        conflicts: Vec::new(),
    });
    let html = report::html(&report, &views).unwrap();
    let lines = format!(
        "(+{} -{} in its own commits: ",
        stack.additions, stack.deletions
    );
    assert!(html.contains(&lines), "{lines}");
}

#[test]
fn only_a_draft_says_it_comes_after_ready_changes() {
    // Find a base of #3668 in the same lane, and the last two pull requests
    // of that lane.
    let report = report();
    let lane = report.change(3668).unwrap().lane;
    let base = [3664, 3665, 3666, 3667]
        .into_iter()
        .find(|n| report.change(*n).unwrap().lane == lane)
        .unwrap();
    let last: Vec<u64> = report.lanes[&lane].iter().rev().take(2).copied().collect();
    assert!(!report.change(3668).unwrap().draft);
    // Make the base and the last two drafts. The base still comes before
    // #3668, which is stacked on it, rather than after the ready ones, and
    // the last two come after every ready pull request. The base's row says
    // the same when it is reported alone, though #3668 and the ready ones
    // aren't reported.
    let drafts = |items: &mut Vec<Item>, _: &mut GitFixture| {
        for item in items.iter_mut() {
            if item.number == base || last.contains(&item.number) {
                item.change.as_mut().unwrap().draft = true;
            }
        }
    };
    let config = candle_config();
    for numbers in [&[][..], &[base]] {
        let (report, views) = built_editing(numbers, &config, drafts);
        let html = report::html(&report, &views).unwrap();
        let base_row = row(&html, base);
        assert!(
            base_row.contains(&format!("; a draft; before {}, stacked on it", link(3668))),
            "{base_row}"
        );
        assert!(!base_row.contains("after those ready"), "{base_row}");
        if numbers.is_empty() {
            let mut at_end: Vec<u64> = report.lanes[&lane].iter().rev().take(2).copied().collect();
            at_end.sort_unstable();
            let mut sorted = last.clone();
            sorted.sort_unstable();
            assert_eq!(at_end, sorted);
            for n in &last {
                assert!(
                    row(&html, *n).contains("; a draft, so after those ready"),
                    "#{n}"
                );
            }
        }
    }
}

#[test]
fn a_cluster_member_reported_alone_follows_the_first() {
    // A fused backward pass reported alone still names the first of its
    // cluster in its lane, though that one isn't reported.
    let fused = [3526, 3613, 3724, 3823, 4059];
    let report = report();
    let lane = &report.lanes[&report.change(4059).unwrap().lane];
    let mut in_lane = lane.iter().filter(|n| fused.contains(n));
    let (first, next) = (*in_lane.next().unwrap(), *in_lane.next().unwrap());
    let (alone, views) = built(&[next]);
    let html = report::html(&alone, &views).unwrap();
    let says = format!("follows {}, the first of its ", link(first));
    assert!(row(&html, next).contains(&says), "{}", row(&html, next));
}

#[test]
fn a_base_first_in_its_cluster_is_explained_once() {
    // Put #3668 and one of its bases in a cluster. The base comes first,
    // and #3668's row explains that as its base, not again as the first of
    // its cluster.
    let (mut report, views) = views();
    let lane = report.change(3668).unwrap().lane;
    let base = [3664, 3665, 3666, 3667]
        .into_iter()
        .find(|n| report.change(*n).unwrap().lane == lane)
        .unwrap();
    report.clusters.push(vec![base, 3668]);
    let cluster = report.clusters.len() - 1;
    for change in report.changes.iter_mut() {
        if change.number == base || change.number == 3668 {
            change.cluster = Some(cluster);
        }
    }
    let html = report::html(&report, &views).unwrap();
    let row = row(&html, 3668);
    assert!(row.contains(&link(base)), "{row}");
    assert!(!row.contains("first in the lane of its"), "{row}");
}

#[test]
fn the_glossary_states_the_targets_rules() {
    let (report, views) = views();
    let html = report::html(&report, &views).unwrap();
    let glossary = &html[html.find("<dl id=\"glossary\"").unwrap()..];
    let glossary = &glossary[..glossary.find("</dl>").unwrap()];
    // The careful files, low-risk types and never-batched type from
    // Candle's target config.
    assert!(glossary.contains("candle-core/src/backprop.rs"));
    assert!(glossary.contains("candle-core/src/*_backend/device.rs)"));
    assert!(glossary.contains("has only the types docs and infra with at most 50 lines"));
    assert!(glossary.contains("low-risk changes of type cpu-perf, which are never batched"));
    assert!(glossary.contains("edits at least 10% of some kind&#39;s end points"));
    assert!(glossary.contains(
        "or edits at most one end point (other than the backends, which other code runs on) \
         and no shared source. Otherwise medium, because it edits shared source, more than one \
         end point, or one of the backends; each row gives the reason. Shared source is code \
         that other code depends on: source files outside every end point, the backends, and \
         careful files."
    ));
    for name in ["model-add", "model-change", "op-kernel", "cpu-perf", "docs"] {
        assert!(glossary.contains(name), "{name}");
    }
    assert!(glossary.contains(&format!(
        "Review time assumes {:.0} effective lines an hour",
        report.lines_per_hour
    )));
}

#[test]
fn the_history_row_counts_come_from_the_report() {
    let report = report();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture = Fixture::load(&root.join("tests/fixtures/huggingface-candle.json")).unwrap();
    let row = history::counts(&report).unwrap();
    let columns: Vec<&str> = row.iter().map(|(column, _)| column.as_str()).collect();
    assert_eq!(
        columns,
        [
            "date",
            "commit",
            "pull_requests",
            "issues",
            "fast",
            "standard",
            "careful",
            "already_merged",
            "bump_landed",
            "fixes_closed",
            "duplicates",
            "edits_others",
            "copies_code",
            "too_large"
        ]
    );
    let value = |name: &str| {
        row.iter()
            .find(|(column, _)| column == name)
            .unwrap()
            .1
            .clone()
    };
    // The day the fixtures were recorded, in UTC.
    assert_eq!(value("date"), "2026-11-30");
    assert_eq!(value("commit"), report.commit);
    // 46 open pull requests and 9 open issues; #3582 is closed, so it isn't
    // counted.
    assert_eq!(value("pull_requests"), "46");
    assert_eq!(value("issues"), "9");
    // The issue count is every open issue, as the report counts them for
    // the site's index page, not only those an open pull request fixes.
    let open = (fixture.items.iter())
        .filter(|item| item.kind == ItemKind::Issue && item.state == ItemState::Open)
        .count();
    assert_eq!(report.open_issues, open);
    assert!(report.issues.len() < open, "{}", report.issues.len());
    for lane in Lane::REVIEW {
        assert_eq!(value(lane.name()), report.lanes[&lane].len().to_string());
    }
    // #3582 is closed, and three open pull requests still say they fix it.
    assert_eq!(value("fixes_closed"), "3");
    for name in ["duplicates", "edits-others", "copies-code", "too-large"] {
        let breaking = report
            .changes
            .iter()
            .filter(|change| change.checks.iter().any(|check| check.name() == name))
            .count();
        assert!(breaking > 0, "{name}");
        assert_eq!(value(&name.replace('-', "_")), breaking.to_string());
    }
    // A snapshot with no sync time has no date to record the counts under.
    let unsynced = Report {
        synced_at: None,
        ..report
    };
    assert!(history::counts(&unsynced).is_err());
}

#[test]
fn the_days_order_has_every_open_pull_request_in_the_reports_order() {
    let report = report();
    let order = history::order(&report).unwrap();
    let mut lines = order.lines();
    assert_eq!(lines.next().unwrap(), history::ORDER_COLUMNS.join(","));
    let rows: Vec<Vec<&str>> = lines.map(|line| line.split(',').collect()).collect();
    assert_eq!(rows.len(), report.changes.len());
    for row in &rows {
        assert_eq!(row.len(), history::ORDER_COLUMNS.len(), "{row:?}");
    }
    // Lane by lane, in each lane's review order, with places from 1.
    let listed: Vec<(&str, usize, u64)> = rows
        .iter()
        .map(|row| (row[0], row[1].parse().unwrap(), row[2].parse().unwrap()))
        .collect();
    let mut expected = Vec::new();
    for lane in Lane::ALL {
        for (i, number) in report.lanes.get(&lane).into_iter().flatten().enumerate() {
            expected.push((lane.name(), i + 1, *number));
        }
    }
    assert_eq!(listed, expected);
    // The facts a place comes from, as the report has them.
    let row = rows.iter().find(|row| row[2] == "3668").unwrap();
    let change = report.change(3668).unwrap();
    assert_eq!(row[6], change.risk.tier.name());
    assert_eq!(row[9], change.votes.total().to_string());
    assert_eq!(row[11], change.size.hours.to_string());
    assert_eq!(row[13], change.conflicts.len().to_string());
    assert_eq!(row[15], change.radius().to_string());
    assert_eq!(
        row[16],
        order::idle_days(change.updated_at, report.synced_at.unwrap()).to_string()
    );
    assert_eq!(row[18], change.score.to_string());
    let fixes: Vec<&Vec<&str>> = rows.iter().filter(|row| !row[8].is_empty()).collect();
    assert!(!fixes.is_empty());
    assert!(
        fixes
            .iter()
            .all(|row| Severity::ALL.iter().any(|s| s.key() == row[8]))
    );
    let checked = rows.iter().find(|row| row[17].contains(' ')).unwrap();
    assert!(
        checked[17]
            .split(' ')
            .all(|name| checks::NAMES.contains(&name))
    );
    // Without a sync time there is no day to file the order under.
    let unsynced = Report {
        synced_at: None,
        ..report
    };
    assert!(history::order(&unsynced).is_err());
}

/// The kind of each relation as its JSON names it, which must match its
/// `kind()`.
fn kinds(relations: &[Relation]) -> Vec<String> {
    relations
        .iter()
        .map(|r| {
            let named = serde_json::to_value(r).unwrap()["kind"]
                .as_str()
                .unwrap()
                .to_string();
            assert_eq!(named, r.kind());
            named
        })
        .collect()
}

#[test]
fn related_changes_outside_the_report_come_after_a_waiting_one_inside_it() {
    // The test labels #3664 and #3236 WIP, which puts them in the waiting
    // lane, and reports only #3668 and #3664.
    let text = format!("{}\n[lanes.waiting]\nlabels = [\"WIP\"]\n", candle_config());
    let (report, views) = built_editing(&[3668, 3664], &text, |items, _| {
        for item in items
            .iter_mut()
            .filter(|item| [3664, 3236].contains(&item.number))
        {
            item.labels.push("WIP".into());
        }
    });
    assert_eq!(report.change(3664).unwrap().lane, Lane::Waiting);
    assert!(report.change(3665).is_none());
    // The page counts only the reported pull requests, both open and
    // waiting, though the lanes place every open one.
    assert_eq!(report.lanes[&Lane::Waiting].len(), 2);
    let html = report::html(&report, &views).unwrap();
    assert!(html.contains(
        "<strong>2 open pull requests</strong>: 1 waiting for review, 1 waiting on their \
         authors or other work."
    ));
    // #3668's four bases relate to it in the same way. The ones the report
    // doesn't include come after the one it does, even though that one is
    // in the last lane.
    let relations = Relations::new(&report);
    let of: Vec<u64> = relations
        .of(3668, &report)
        .iter()
        .map(|&(n, _)| n)
        .collect();
    assert_eq!(of[..4], [3664, 3665, 3666, 3667]);
}

#[test]
fn relations_say_how_each_pair_of_open_changes_relates() {
    let report = report();
    let relations = Relations::new(&report);
    // #3668 contains the commits of four other pull requests, which must
    // merge first, so they are listed first.
    let of = relations.of(3668, &report);
    let stacked: BTreeSet<u64> = of[..4].iter().map(|&(n, _)| n).collect();
    assert_eq!(stacked, BTreeSet::from([3664, 3665, 3666, 3667]));
    assert!(of[..4].iter().all(|(_, r)| *r == [Relation::StackedOn]));
    assert_eq!(relations.between(3664, 3668), [Relation::BaseOf]);
    // Strongest relations first: the same work, then conflicts.
    assert_eq!(
        kinds(relations.between(4082, 4079)),
        [
            "duplicates",
            "conflicts",
            "fix-same-issues",
            "change-same-items"
        ]
    );
    assert_eq!(
        relations.between(3520, 3521),
        [Relation::FixSameIssues { issues: vec![3515] }]
    );
    // Bumps in the same manifests change the same line.
    let Some(Relation::BumpSameDependency { name, manifests }) =
        relations.between(4036, 4137).last()
    else {
        panic!("{:?}", relations.between(4036, 4137));
    };
    assert_eq!(name, "minijinja");
    assert!(manifests.contains(&"candle-examples/Cargo.toml".to_string()));
    // There is one relation per dependency, even when a change bumps it to
    // one version in one manifest and to another in the next.
    let (split, _) = built_editing(&[], &candle_config(), |_, git| {
        let facts = git.facts.iter_mut().find(|f| f.number == 4137).unwrap();
        let file = facts
            .files
            .iter_mut()
            .find(|f| f.path == "candle-wasm-examples/chat-template/Cargo.toml")
            .unwrap();
        file.bumps[0].to = "4".into();
    });
    assert_eq!(split.change(4137).unwrap().bumps.len(), 2);
    let bumps: Vec<Relation> = Relations::new(&split)
        .between(4036, 4137)
        .iter()
        .filter(|r| r.kind() == "bump-same-dependency")
        .cloned()
        .collect();
    assert_eq!(
        bumps,
        [Relation::BumpSameDependency {
            name: "minijinja".into(),
            manifests: vec![
                "candle-examples/Cargo.toml".into(),
                "candle-wasm-examples/chat-template/Cargo.toml".into()
            ]
        }]
    );
    assert!(relations.between(3668, 3612).is_empty());
    // Each relation appears from both sides.
    for change in &report.changes {
        for (other, from_here) in relations.of(change.number, &report) {
            assert_ne!(other, change.number);
            let mirrored: Vec<Relation> = relations
                .between(other, change.number)
                .iter()
                .map(|r| match r {
                    Relation::StackedOn => Relation::BaseOf,
                    Relation::BaseOf => Relation::StackedOn,
                    r => r.clone(),
                })
                .collect();
            let mut from_here = from_here.to_vec();
            let weight = |r: &Relation| kinds(std::slice::from_ref(r));
            from_here.sort_by_key(weight);
            let mut mirrored = mirrored;
            mirrored.sort_by_key(weight);
            assert_eq!(from_here, mirrored, "#{} and #{other}", change.number);
        }
    }

    // The text shows where the change stands, then each pull request it
    // relates to and how.
    let related = Related::new(&report, &relations, &[4082], None);
    let text = report::related_text(&related, &report);
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].starts_with("#4082 Add backward pass for conv_transpose1d "));
    assert!(lines[1].starts_with("  lane "), "{text}");
    assert!(text.contains("\n    #4079 Add backward pass for conv_transpose1d, and fix"));
    assert!(
        text.contains(" open pull requests relate to it: 1 may be the same work, 1 conflicts with it, 1 fixes the same issues, "),
        "{text}"
    );
    assert!(
        text.contains("\n      the same work? both close #4064"),
        "{text}"
    );
    assert!(text.contains("\n      conflicts with this in candle-core/src/backprop.rs"));
    assert!(text.contains("\n      also fixes #4064\n"));
    let stacked = report::related_text(&Related::new(&report, &relations, &[3664], None), &report);
    assert!(
        stacked.contains("\n      it is stacked on this\n"),
        "{stacked}"
    );
    let bumps = report::related_text(&Related::new(&report, &relations, &[4137], None), &report);
    assert!(
        bumps.contains("\n      also bumps minijinja, in candle-examples/Cargo.toml"),
        "{bumps}"
    );
}

/// An edit that replaces open pull request `number` with a local branch, as
/// `related` sees one: change #0, with the pull request's commits, files
/// and opening time, and `proposal` as its title and body.
fn as_branch(number: u64, proposal: Proposal) -> impl Fn(&mut Vec<Item>, &mut GitFixture) {
    move |items, git| {
        let at = items.iter().position(|i| i.number == number).unwrap();
        let item = items.remove(at);
        let change = item.change.unwrap();
        let swap = |n: u64| if n == number { proposed::NUMBER } else { n };
        let facts = git.facts.iter_mut().find(|f| f.number == number).unwrap();
        let branch = Branch {
            base: facts.base.clone(),
            commits: change
                .commits
                .iter()
                .map(|c| BranchCommit {
                    sha: c.sha.clone(),
                    subject: c.headline.clone(),
                    body: String::new(),
                    authored_at: c.authored_at,
                })
                .collect(),
            files: change.files.clone(),
        };
        let at = item.created_at;
        items.push(proposed::item(
            "huggingface/candle",
            "upstream/main",
            "topic",
            None,
            &branch,
            &proposal,
            at,
        ));
        facts.number = proposed::NUMBER;
        for conflict in &mut git.conflicts.pairs {
            let (a, b) = (swap(conflict.pair.0), swap(conflict.pair.1));
            conflict.pair = (a.min(b), a.max(b));
        }
        git.conflicts.pairs.sort_by_key(|c| c.pair);
        for n in &mut git.conflicts.with_rev {
            *n = swap(*n);
        }
        git.conflicts.with_rev.sort_unstable();
        for radius in &mut git.graph.changes {
            radius.number = swap(radius.number);
        }
        for copies in &mut git.repeats.changes {
            copies.number = swap(copies.number);
        }
    }
}

#[test]
fn a_branch_relates_to_open_work_as_the_pull_request_it_would_open() {
    let config = candle_config();
    let pr = report();
    let at_pr = Relations::new(&pr);
    let swap = |n: u64| if n == 4082 { proposed::NUMBER } else { n };
    let seen = |relations: &Relations, report: &Report, n: u64| -> Vec<(u64, Vec<Relation>)> {
        relations
            .of(n, report)
            .into_iter()
            .map(|(other, r)| (swap(other), r.to_vec()))
            .collect()
    };
    // With the pull request's title and body, the branch relates to open
    // work exactly as the pull request does.
    let item = Fixture::load(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/huggingface-candle.json"),
    )
    .unwrap()
    .item(4082)
    .unwrap()
    .clone();
    let proposal = Proposal {
        title: Some(item.title.clone()),
        body: Some(item.body.clone()),
    };
    let (branch, _) = built_editing(&[], &config, as_branch(4082, proposal));
    let at_branch = Relations::new(&branch);
    assert_eq!(seen(&at_branch, &branch, 0), seen(&at_pr, &pr, 4082));
    let change = branch.change(proposed::NUMBER).unwrap();
    let reach = |c: &report::ChangeReport| format!("{:?}", c.reach);
    assert_eq!(reach(change), reach(pr.change(4082).unwrap()));
    assert!(change.checks.iter().any(|c| c.name() == "duplicates"));

    // From its commits alone, before a description is written, the branch
    // is still the same work as #4079, though it names no issue it fixes.
    let (bare, _) = built_editing(&[], &config, as_branch(4082, Proposal::default()));
    let relations = Relations::new(&bare);
    assert_eq!(
        kinds(relations.between(0, 4079)),
        ["duplicates", "conflicts", "change-same-items"]
    );
    let named = relations::Branch {
        name: "topic".into(),
        head: "abc".into(),
        commits: 1,
        in_place_of: None,
    };
    let related = Related::new(&bare, &relations, &[proposed::NUMBER], Some(&named));
    let text = report::related_text(&related, &bare);
    assert!(
        text.starts_with(&format!(
            "topic as a pull request against upstream/main ({}), 1 commit: ",
            bare.short_commit()
        )),
        "{text}"
    );
    assert!(text.contains("\n  check: duplicates an open pull request: #4079"));
    let json = to_ascii_json(&related).unwrap();
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(value["branch"]["name"], "topic");
    assert_eq!(value["changes"][0]["change"]["number"], 0);
    let first = &value["changes"][0]["related"][0];
    assert_eq!(first["number"], 4079);
    assert_eq!(first["relations"][0]["kind"], "duplicates");
}

/// Whether two of a plan's changes can't both be merged: they conflict, or
/// look like the same work.
fn exclusive(relations: &Relations, a: u64, b: u64) -> bool {
    relations
        .between(a, b)
        .iter()
        .any(|r| matches!(r, Relation::Conflicts { .. } | Relation::Duplicates { .. }))
}

fn why(plan: &Plan, number: u64) -> Option<LeftOutReason> {
    plan.left_out
        .iter()
        .find(|l| l.number == number)
        .map(|l| l.why.clone())
}

#[test]
fn a_lane_plan_merges_the_most_valuable_set_and_explains_the_rest() {
    let report = built_from(&[], &without_fixes_first()).0;
    let relations = Relations::new(&report);
    let plan = together::plan(&report, &relations, &Scope::Lane(Lane::Standard, 12));
    assert_eq!(plan.scope, "standard lane");
    assert_eq!(plan.considered, report.lanes[&Lane::Standard][..12]);
    assert_eq!(plan.merge, [3082, 3724, 3526, 4113, 4082]);
    // #3724, #3823 and #4059 look like the same work: the one worth most
    // is merged.
    assert_eq!(
        why(&plan, 3823),
        Some(LeftOutReason::SameWork { with: 3724 })
    );
    assert_eq!(
        why(&plan, 4059),
        Some(LeftOutReason::SameWork { with: 3724 })
    );
    assert_eq!(
        why(&plan, 4079),
        Some(LeftOutReason::SameWork { with: 4082 })
    );
    let score = |n: u64| report.change(n).unwrap().score;
    assert!(score(3724) > score(3823) && score(3724) > score(4059));
    assert_eq!(
        why(&plan, 3612),
        Some(LeftOutReason::Conflicts {
            with: 3724,
            files: vec!["candle-nn/tests/ops.rs".into()]
        })
    );
    assert_eq!(why(&plan, 3613), Some(LeftOutReason::ConflictsWithRev));
    // Each change considered is either merged or left out, exactly once,
    // and those left out keep the order they were considered in.
    let mut all: Vec<u64> = plan.merge.clone();
    all.extend(plan.left_out.iter().map(|l| l.number));
    all.sort_unstable();
    let mut considered = plan.considered.clone();
    considered.sort_unstable();
    assert_eq!(all, considered);
    let out: Vec<u64> = plan.left_out.iter().map(|l| l.number).collect();
    let mut in_order = out.clone();
    in_order.sort_by_key(|n| plan.considered.iter().position(|c| c == n));
    assert_eq!(out, in_order);
    for (i, &a) in plan.merge.iter().enumerate() {
        for &b in &plan.merge[i + 1..] {
            assert!(!exclusive(&relations, a, b), "#{a} and #{b}");
        }
    }
    assert!(!plan.merged);
    // The plan's edges join only changes it considered.
    assert!(plan.edges.contains(&together::Edge {
        from: 3612,
        to: 3724,
        kind: "conflicts"
    }));
    for edge in &plan.edges {
        assert!(plan.considered.contains(&edge.from) && plan.considered.contains(&edge.to));
    }
    for kind in ["duplicates", "change-same-items"] {
        assert!(plan.edges.contains(&together::Edge {
            from: 3724,
            to: 3823,
            kind
        }));
    }
    // With a smaller count, only the lane's first few are considered.
    let plan = together::plan(&report, &relations, &Scope::Lane(Lane::Standard, 3));
    assert_eq!(plan.considered, [3082, 3724, 3526]);
    // Every lane that has changes gets a plan.
    let mut emptied = report_of(&[]);
    assert_eq!(together::lanes(&emptied, 5).len(), 3);
    emptied.lanes.insert(Lane::Careful, Vec::new());
    assert_eq!(
        together::lanes(&emptied, 5),
        [Scope::Lane(Lane::Fast, 5), Scope::Lane(Lane::Standard, 5)]
    );
    // The same work isn't merged twice, even where it merges cleanly.
    let (report, _) = built_editing(&[], &without_fixes_first(), |_, git| {
        git.conflicts
            .pairs
            .retain(|c| ![3823, 4059].contains(&c.pair.0) && ![3823, 4059].contains(&c.pair.1));
    });
    let relations = Relations::new(&report);
    assert!(
        !relations
            .between(3724, 3823)
            .iter()
            .any(|r| matches!(r, Relation::Conflicts { .. }))
    );
    let plan = together::plan(&report, &relations, &Scope::Lane(Lane::Standard, 12));
    assert_eq!(
        why(&plan, 3823),
        Some(LeftOutReason::SameWork { with: 3724 })
    );
    assert_eq!(
        why(&plan, 4059),
        Some(LeftOutReason::SameWork { with: 3724 })
    );
}

#[test]
fn a_topic_plan_considers_its_first_pull_requests_in_review_order_with_drafts_last() {
    let report = built_from(&[], &without_fixes_first()).0;
    let relations = Relations::new(&report);
    let topic = "model-abstraction/kv-cache";
    let plan = together::plan(&report, &relations, &Scope::Topic(topic.into(), 12));
    assert_eq!(plan.scope, format!("topic {topic}"));
    assert_eq!(plan.considered, [3236, 4113, 3684, 3665, 3768]);
    assert!(report.change(3768).unwrap().draft);
    assert_eq!(why(&plan, 3768), Some(LeftOutReason::Draft));
    assert_eq!(plan.merge, [3236, 4113, 3665]);
    // Changes with a subtopic have the topic too, and a draft comes after
    // the ready ones of later lanes.
    let plan = together::plan(
        &report,
        &relations,
        &Scope::Topic("model-abstraction".into(), 40),
    );
    assert_eq!(report.change(3768).unwrap().lane, Lane::Standard);
    assert_eq!(report.change(4110).unwrap().lane, Lane::Careful);
    assert!(plan.considered.contains(&4110));
    assert_eq!(plan.considered.last(), Some(&3768));
    // Chosen pull requests are considered once each, even if given twice.
    let plan = together::plan(&report, &relations, &Scope::Chosen(vec![3082, 3724, 3082]));
    assert_eq!(plan.considered, [3082, 3724]);
    assert_eq!(plan.merge, [3082, 3724]);
}

#[test]
fn a_plan_says_which_open_changes_then_need_a_rebase() {
    let report = built_from(&[], &without_fixes_first()).0;
    let relations = Relations::new(&report);
    let plan = together::plan(&report, &relations, &Scope::Topic("performance".into(), 12));
    assert!(plan.merge.contains(&3823) && plan.merge.contains(&3612));
    // #3724 isn't in the topic, and conflicts with two of the pull requests
    // the plan merges.
    assert!(!plan.considered.contains(&3724));
    let numbers: Vec<(u64, Vec<u64>)> = plan
        .rebase
        .iter()
        .map(|r| (r.number, r.with.iter().map(|w| w.number).collect()))
        .collect();
    assert_eq!(numbers, [(3724, vec![3823, 3612])]);
    for rebase in &plan.rebase {
        for with in &rebase.with {
            let pair = (
                rebase.number.min(with.number),
                rebase.number.max(with.number),
            );
            let conflict = report
                .conflicts
                .pairs
                .iter()
                .find(|c| c.pair == pair)
                .unwrap();
            assert_eq!(with.files, conflict.files);
        }
    }
    // The standard lane's plan leaves no other pull request needing a
    // rebase.
    let plan = together::plan(&report, &relations, &Scope::Lane(Lane::Standard, 12));
    assert!(plan.rebase.is_empty());
}

#[test]
fn a_change_stacked_on_others_is_merged_after_them_or_left_out() {
    // The #3668 stack, as if each of its pull requests merged cleanly onto
    // the revision.
    let (report, _) = built_editing(&[], &candle_config(), |_, git| {
        git.conflicts
            .with_rev
            .retain(|n| !(3664..=3668).contains(n));
    });
    let relations = Relations::new(&report);
    let chosen = vec![3668, 3667, 3666, 3665, 3664];
    let plan = together::plan(&report, &relations, &Scope::Chosen(chosen.clone()));
    assert_eq!(plan.considered, chosen);
    assert_eq!(plan.merge.len(), 5);
    assert_eq!(plan.merge.last(), Some(&3668));
    for base in [3664, 3665, 3666, 3667] {
        assert!(plan.edges.contains(&together::Edge {
            from: 3668,
            to: base,
            kind: "stacked-on"
        }));
    }
    // Without all its bases it can't be merged.
    let plan = together::plan(&report, &relations, &Scope::Chosen(vec![3668, 3666]));
    assert_eq!(plan.merge, [3666]);
    assert_eq!(
        why(&plan, 3668),
        Some(LeftOutReason::StackedOn { base: 3664 })
    );
    // Nor with a base that doesn't merge onto the revision.
    let report = report_of(&[]);
    let relations = Relations::new(&report);
    let plan = together::plan(&report, &relations, &Scope::Chosen(chosen));
    assert_eq!(why(&plan, 3667), Some(LeftOutReason::ConflictsWithRev));
    assert_eq!(why(&plan, 3668), Some(LeftOutReason::ConflictsWithRev));
    let plan = together::plan(&report, &relations, &Scope::Chosen(vec![3666, 3667]));
    assert_eq!(plan.merge, [3666]);
}

/// Runs git in `dir`, ignoring the user's global and system config, and
/// returns its trimmed output.
fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

#[test]
fn a_plan_is_merged_with_git_one_change_at_a_time() {
    let report = built_from(&[], &without_fixes_first()).0;
    let relations = Relations::new(&report);
    let mut plan = together::plan(&report, &relations, &Scope::Lane(Lane::Standard, 12));
    assert_eq!(plan.merge, [3082, 3724, 3526, 4113, 4082]);
    // A repository where #3724 and #3526 edit the same line, and #4113's
    // head isn't known.
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    std::fs::create_dir_all(&source).unwrap();
    git(&source, &["init", "-q", "-b", "main"]);
    let file = |edit: Option<(usize, &str)>| -> String {
        (1..=12)
            .map(|n| match edit {
                Some((at, text)) if at == n => format!("line {n} {text}\n"),
                _ => format!("line {n}\n"),
            })
            .collect()
    };
    let commit = |name: &str, edit: Option<(usize, &str)>| {
        if name != "main" {
            git(&source, &["checkout", "-q", "-B", name, "main"]);
        }
        std::fs::write(source.join("a.txt"), file(edit)).unwrap();
        git(&source, &["add", "-A"]);
        git(&source, &["commit", "-q", "--no-verify", "-m", name]);
        git(&source, &["rev-parse", "HEAD"])
    };
    let main = commit("main", None);
    let heads: HashMap<u64, String> = [
        (3082, commit("a", Some((1, "a")))),
        (3724, commit("b", Some((4, "b")))),
        (3526, commit("c", Some((4, "c")))),
        (4082, commit("d", Some((10, "d")))),
    ]
    .into();
    let work = WorkClone::open(&dir.path().join("work.git"), &source).unwrap();
    let merges = work.merges().unwrap();
    plan.merge_with(&report, &relations, &merges, &main, &heads)
        .unwrap();
    assert!(plan.merged);
    assert_eq!(plan.merge, [3082, 3724, 4082]);
    assert_eq!(
        why(&plan, 3526),
        Some(LeftOutReason::Together {
            files: vec!["a.txt".into()]
        })
    );
    assert_eq!(why(&plan, 4113), Some(LeftOutReason::Unread));
    // What was left out before is still left out, in the order considered.
    assert_eq!(
        why(&plan, 3823),
        Some(LeftOutReason::SameWork { with: 3724 })
    );
    let out: Vec<u64> = plan.left_out.iter().map(|l| l.number).collect();
    let mut in_order = out.clone();
    in_order.sort_by_key(|n| plan.considered.iter().position(|c| c == n));
    assert_eq!(out, in_order);
    assert_eq!(out.len() + plan.merge.len(), plan.considered.len());
    // Once git leaves #3823 out (its head isn't known), #4059, the same
    // work, is no longer kept out, and what then needs a rebase is worked
    // out again.
    let mut plan = together::plan(&report, &relations, &Scope::Topic("performance".into(), 12));
    assert_eq!(plan.merge, [3666, 3823, 3612, 3722, 3665]);
    assert_eq!(
        why(&plan, 4059),
        Some(LeftOutReason::SameWork { with: 3823 })
    );
    assert_eq!(plan.rebase.len(), 1);
    let heads: HashMap<u64, String> = [
        (3666, commit("e", Some((1, "e")))),
        (3612, commit("f", Some((4, "f")))),
        (3722, commit("g", Some((7, "g")))),
        (3665, commit("h", Some((10, "h")))),
        (4059, commit("i", Some((12, "i")))),
    ]
    .into();
    let work = WorkClone::open(&dir.path().join("work.git"), &source).unwrap();
    let merges = work.merges().unwrap();
    plan.merge_with(&report, &relations, &merges, &main, &heads)
        .unwrap();
    assert_eq!(why(&plan, 3823), Some(LeftOutReason::Unread));
    assert_eq!(plan.merge, [3666, 4059, 3612, 3722, 3665]);
    assert_eq!(why(&plan, 4059), None);
    // A reason that refers to another change is consistent with the plan:
    // the same work or a conflict refers to a change that is merged, and a
    // missing base to one that isn't.
    for left in &plan.left_out {
        match &left.why {
            LeftOutReason::SameWork { with } | LeftOutReason::Conflicts { with, .. } => {
                assert!(plan.merge.contains(with), "{left:?}")
            }
            LeftOutReason::StackedOn { base } => assert!(!plan.merge.contains(base), "{left:?}"),
            _ => {}
        }
    }
    let rebase: Vec<(u64, Vec<u64>)> = plan
        .rebase
        .iter()
        .map(|r| (r.number, r.with.iter().map(|w| w.number).collect()))
        .collect();
    // #3526 conflicts with #4059 too.
    assert_eq!(rebase, [(3724, vec![4059, 3612]), (3526, vec![4059])]);
    // The page's plans: one for each lane and one for each topic with two
    // or more changes, each merged with git.
    let plans = together::plans(&report, &merges, &main, &HashMap::new()).unwrap();
    let mut scopes = vec![
        "fast lane".to_string(),
        "standard lane".into(),
        "careful lane".into(),
    ];
    scopes.extend(
        report
            .topics
            .iter()
            .filter(|t| t.changes >= 2)
            .map(|t| format!("topic {}", t.name)),
    );
    assert!(scopes.len() > 3 && report.topics.iter().any(|t| t.changes == 1));
    assert_eq!(
        plans.iter().map(|p| p.scope.clone()).collect::<Vec<_>>(),
        scopes
    );
    // The plans are put into the report. If git fails, as on a head it
    // can't read, the report still gets every plan, and a warning too.
    let mut with_plans = report_of(&[]);
    let warnings = with_plans.warnings.len();
    together::put_in(&mut with_plans, &work, &HashMap::new());
    assert_eq!(with_plans.together.len(), plans.len());
    assert_eq!(with_plans.warnings.len(), warnings);
    let unreadable: HashMap<u64, String> = [(3082, "0".repeat(40))].into();
    together::put_in(&mut with_plans, &work, &unreadable);
    assert_eq!(with_plans.together.len(), plans.len());
    assert_eq!(with_plans.warnings.len(), warnings + 1);
    assert!(
        with_plans.warnings[warnings]
            .starts_with("could not plan which pull requests to merge together: ")
    );
    for plan in &plans {
        assert!(plan.merged && plan.merge.is_empty(), "{}", plan.scope);
        assert_eq!(plan.considered.len().min(12), plan.considered.len());
    }
}

#[test]
fn the_merge_together_tab_lists_each_plan() {
    let (mut report, views) = built_from(&[], &without_fixes_first());
    let html = report::html(&report, &views).unwrap();
    assert!(html.contains("<section id=\"together\" class=\"tab\">"));
    assert!(html.contains("No merge plans"));
    let relations = Relations::new(&report);
    report.together = vec![
        together::plan(&report, &relations, &Scope::Lane(Lane::Standard, 12)),
        together::plan(
            &report,
            &relations,
            &Scope::Topic("model-abstraction/kv-cache".into(), 12),
        ),
    ];
    let views = views_of(&report);
    assert_eq!(views.together, report.together);
    assert_eq!(
        views.prs[&3724].score,
        (report.change(3724).unwrap().score * 100.0).round() / 100.0
    );
    let html = report::html(&report, &views).unwrap();
    let start = html
        .find("<article class=\"plan\" id=\"plan-standard\" data-plan=\"standard lane\">")
        .unwrap();
    let plan = &html[start..start + html[start..].find("</article>").unwrap()];
    assert!(plan.contains(
        "<h3>Standard lane</h3>\n<p class=\"verdict\"><b>5 of the first 12</b> can go \
         together, by what is known of each pair, "
    ));
    // The set is listed in merge order, each pull request linked, and
    // each can be merged alone.
    let merge = &plan[plan.find("<ol class=\"suite\">").unwrap()..plan.find("</ol>").unwrap()];
    let at: Vec<usize> = [3082, 3724, 3526, 4113, 4082]
        .iter()
        .map(|n| {
            merge
                .find(&format!("<a href=\"#pr-{n}\">#{n}</a>"))
                .unwrap()
        })
        .collect();
    assert!(at.windows(2).all(|w| w[0] < w[1]));
    assert!(plan.contains(&format!(
        "git pull --no-ff --no-edit https://github.com/{} pull/3082/head\n",
        report.repository
    )));
    assert!(plan.contains(" &#xb7; the same work as <a href=\"#pr-3724\">#3724</a></small>"));
    assert!(plan.contains(
        " &#xb7; conflicts with <a href=\"#pr-3724\">#3724</a> in \
         <code>candle-nn/tests/ops.rs</code>"
    ));
    assert!(html.contains("data-plan=\"topic model-abstraction/kv-cache\""));
    assert!(html.contains(
        "<h3>Topic model-abstraction/kv-cache</h3>\n<p class=\"verdict\"><b>3 of the first \
         5</b>"
    ));
    assert!(html.contains(" &#xb7; a draft</small>"));
    assert!(!html.contains("No merge plans"));
}

#[test]
fn a_built_lane_set_is_shown_with_its_plan() {
    let (mut report, _) = views();
    let relations = Relations::new(&report);
    report.together = [Lane::Fast, Lane::Standard]
        .map(|lane| together::plan(&report, &relations, &Scope::Lane(lane, 12)))
        .to_vec();
    let plain = report::html(&report, &views_of(&report)).unwrap();
    assert!(!plain.contains("<p class=\"built\">"));
    assert!(!plain.contains("also built and tested"));
    let step = |name: &str, passed: bool, seconds: u64, output: &str| fork::StepRun {
        name: name.into(),
        passed,
        seconds,
        output: output.into(),
    };
    let passes = fork::Run {
        steps: vec![step("check", true, 95, ""), step("test", true, 3725, "")],
    };
    let failed = step("test", false, 610, "error: <b>no</b>\n  \u{2192} here");
    let mut picked = fork::BuiltPlan {
        scope: "standard lane".into(),
        branch: "picks-standard".into(),
        revision: report.commit.clone(),
        tip: "abc".into(),
        merged: vec![3082, 3724],
        built: fork::BuildResult {
            merged: vec![3082, 3724],
            tip: "abc".into(),
            run: passes,
            left_out: vec![
                fork::LeftOutByBuild {
                    number: 3526,
                    why: fork::BuildBreak::Fails {
                        step: failed.clone(),
                    },
                },
                fork::LeftOutByBuild {
                    number: 4113,
                    why: fork::BuildBreak::StackedOn { on: 3526 },
                },
                fork::LeftOutByBuild {
                    number: 4082,
                    why: fork::BuildBreak::Conflicts,
                },
            ],
            revision: None,
            stopped: false,
        },
    };
    // The plan's own block, which the page's script shows on its own.
    let plan_of = |report: &Report| {
        let html = report::html(report, &views_of(report)).unwrap();
        let start = html
            .find("<article class=\"plan\" id=\"plan-standard\" data-plan=\"standard lane\">")
            .unwrap();
        let end = start + html[start..].find("</article>").unwrap();
        (html[start..end].to_string(), html)
    };
    report.built = vec![picked.clone()];
    let (plan, html) = plan_of(&report);
    assert!(html.is_ascii());
    // Only the lanes that were built are described as built.
    assert!(html.contains(" The set of the standard lane is also built and tested with the"));
    assert!(plan.contains(
        "<span class=\"pill ok\" title=\"Merged in this order and built in a sandbox, the set \
         passes every step: check, test.\">builds, tests pass</span>"
    ));
    assert!(plan.contains(
        "<p class=\"built\">Built and tested in a sandbox as the branch \
         <code>picks-standard</code>, one merge commit per pull request, with 2 of them merged."
    ));
    assert!(plan.contains("<h4>Left out after building <span class=\"count\">3</span></h4>"));
    assert!(plan.contains(
        " &#xb7; fails test on both runs when merged after the ones above it, though those \
         pass; after 10 min, 2 lines of output shown</small><details class=\"fold\"><summary>\
         Output</summary><pre class=\"printed\">error: &lt;b&gt;no&lt;/b&gt;\n  &#x2192; \
         here</pre></details></li>"
    ));
    assert!(
        plan.contains(
            " &#xb7; stacked on <a href=\"#pr-3526\">#3526</a>, which was left out</small>"
        )
    );
    assert!(plan.contains(" &#xb7; its merge conflicts with the pull requests before it</small>"));
    assert!(plan.contains(" It passes check in 95 s, test in 62 min.</p>"));
    // The revision fails too, and the build ran on a revision other than
    // the plan's.
    picked.built.left_out.clear();
    picked.built.run = fork::Run {
        steps: vec![step("check", true, 5, ""), failed.clone()],
    };
    picked.built.revision = Some(fork::Run {
        steps: vec![step("check", false, 7, "it fails")],
    });
    picked.revision = "0123456789abcdef".into();
    report.built = vec![picked.clone()];
    let (plan, _) = plan_of(&report);
    assert!(plan.contains(
        "<code>picks-standard</code>, on 0123456789ab instead of the plan's revision, one"
    ));
    assert!(!plan.contains("Left out after building"));
    // The badge doesn't blame the set for what the revision fails.
    let branch = report.rev.rsplit('/').next().unwrap();
    assert!(plan.contains(&format!(
        "<span class=\"pill warn\" title=\"{} fails check without any of these pull requests, \
         so no merge is to blame and none is left out. The set fails test as well, and the steps \
         after it did not run.\">{branch} fails check</span>",
        report.rev
    )));
    assert!(plan.contains(&format!(
        " The branch fails test, but {} (0123456789ab) itself already fails check, an \
         earlier step, so the failure can&#39;t be traced to any merge and no pull request is left \
         out for it; after 7 s, 1 line of output shown.</p>\n<details class=\"fold\"><summary>\
         Output</summary><pre class=\"printed\">it fails</pre></details>",
        report.rev
    )));
    picked.built.revision = Some(fork::Run {
        steps: vec![step("check", true, 5, ""), failed.clone()],
    });
    report.built = vec![picked.clone()];
    let (plan, _) = plan_of(&report);
    assert!(plan.contains(&format!("\">{branch} fails test too</span>")));
    // Without the revision failing, the set fails.
    picked.built.revision = None;
    report.built = vec![picked.clone()];
    let (plan, _) = plan_of(&report);
    assert!(plan.contains(
        "<span class=\"pill bad\" title=\"Merged in this order and built in a sandbox, the set \
         fails test; the output is below.\">fails test</span>"
    ));
    // The build stopped at its time limit, either while finding which
    // merge fails or before the branch itself was run.
    picked.revision = report.commit.clone();
    picked.built.revision = None;
    picked.built.stopped = true;
    report.built = vec![picked.clone()];
    let (plan, _) = plan_of(&report);
    assert!(plan.contains(
        " The branch fails test; after 10 min, 2 lines of output shown.</p>\n<details \
         class=\"fold\"><summary>Output</summary><pre class=\"printed\">error: \
         &lt;b&gt;no&lt;/b&gt;\n  &#x2192; here</pre></details>\n<p class=\"note\">The build hit \
         its time limit before the failing merge was found.</p>"
    ));
    let text = report::built_text(&picked.built, &report);
    assert!(
        text.starts_with("The branch fails test; after 10 min, 2 lines"),
        "{text}"
    );
    assert!(
        text.ends_with("before the failing merge was found.\n"),
        "{text}"
    );
    picked.built.run = fork::Run::default();
    report.built = vec![picked.clone()];
    let (plan, _) = plan_of(&report);
    assert!(plan.contains(
        "with 2 of them merged.</p>\n<p class=\"note\">The build hit its time limit before the \
         branch finished its steps.</p>"
    ));
    assert!(plan.contains(
        "<span class=\"pill warn\" title=\"The build ran out of time before it finished; what it \
         found so far is below.\">build stopped early</span>"
    ));
    assert!(!plan.contains("It passes"));
    assert_eq!(
        report::built_text(&picked.built, &report),
        "The build hit its time limit before the branch finished its steps.\n"
    );
    // A build of another plan's scope isn't shown with this plan; with
    // builds of both, the introduction names both lanes.
    let mut fast = picked.clone();
    fast.scope = "fast lane".into();
    report.built = vec![fast.clone()];
    let (plan, _) = plan_of(&report);
    assert!(!plan.contains("<p class=\"built\">"));
    report.built = vec![picked.clone(), fast];
    let (_, html) = plan_of(&report);
    assert!(
        html.contains(" The sets of the fast lane and the standard lane are also built and tested")
    );
    // A build whose plan the report doesn't have gives a warning and isn't
    // shown anywhere.
    let mut careful = picked;
    careful.scope = "careful lane".into();
    careful.branch = "picks-careful".into();
    together::put_built(&mut report, vec![careful]);
    assert!(report.warnings.iter().any(|w| w
        == "the branch picks-careful was built from the plan \"careful lane\", which is not in \
            this report, so its build results are not shown"));
    let html = report::html(&report, &views_of(&report)).unwrap();
    assert!(!html.contains("<h4>Built</h4>") && !html.contains("built and tested too"));
}

#[test]
fn together_prints_a_plan_as_text_and_json() {
    let report = report();
    let relations = Relations::new(&report);
    let plan = together::plan(&report, &relations, &Scope::Topic("performance".into(), 12));
    let text = report::together_text(std::slice::from_ref(&plan), &report);
    assert!(text.is_ascii());
    let lines: Vec<&str> = text.lines().collect();
    assert!(
        lines[0].starts_with("Topic performance, its first 12: merge 5, in this order (score ")
    );
    let first = report.change(plan.merge[0]).unwrap();
    assert_eq!(
        lines[1],
        format!(
            "   1. #{} ({} lane, place {}), score {:.2}: {}",
            first.number,
            first.lane.name(),
            first.rank,
            first.score,
            first.title
        )
    );
    assert!(text.contains(&format!(
        "\n    #4059 (standard lane, place {}): the same work as #3823\n",
        report.change(4059).unwrap().rank
    )));
    assert!(text.contains(
        "  Then needing a rebase, 1:\n    #3724 (standard lane, place 2): conflicts with \
             #3823 in "
    ));
    assert!(text.ends_with("  Not merged with git: chosen from pairwise conflicts only.\n"));
    let json: serde_json::Value = serde_json::from_str(&to_ascii_json(&plan).unwrap()).unwrap();
    let left = json["left_out"].as_array().unwrap();
    let same = left.iter().find(|l| l["number"] == 4059).unwrap();
    assert_eq!(
        same["why"],
        serde_json::json!({"kind": "same-work", "with": 3823})
    );
    assert_eq!(json["rebase"][0]["with"][0]["number"], 3823);
}

#[test]
fn a_merge_commit_refers_to_its_pull_request_without_linking_it() {
    let mut report = report();
    let change = report
        .changes
        .iter_mut()
        .find(|c| c.number == 3823)
        .unwrap();
    change.title = "Fuse the backward pass \u{2014} faster (fixes #2168, a/b#3, GH-4, \
                    https://x.org/y and http://z, # 5, C#, GH-x)"
        .into();
    assert_eq!(
        report::merge_message(&report, 3823),
        "Merge pull request 3823: Fuse the backward pass - faster (fixes number 2168, \
         a/bnumber 3, GH 4, x.org/y and z, # 5, C#, GH-x)\n"
    );
    assert_eq!(report::merge_message(&report, 1), "Merge pull request 1\n");
}

#[test]
fn a_branch_merges_its_set_by_number_each_after_its_bases() {
    // #3 is stacked on #7 although #7 was opened later, as can happen in an
    // author's own stack; #7 is still merged first.
    let mut report = report();
    let mut stack = report.stacks[0].clone();
    stack.number = 3;
    stack.bases = vec![7];
    report.stacks.push(stack);
    let order = together::branch_order(&report, &[9, 3, 1, 7, 5]);
    assert_eq!(order, [1, 5, 7, 3, 9]);
}

#[test]
fn a_built_branch_reports_what_it_passes_and_what_was_left_out() {
    let report = report();
    let step = |name: &str, passed: bool, seconds: u64, output: &str| fork::StepRun {
        name: name.into(),
        passed,
        seconds,
        output: output.into(),
    };
    let passes = fork::Run {
        steps: vec![
            step("check", true, 95, ""),
            step("test", true, 3725, ""),
            step("doc-test", true, 10790, ""),
        ],
    };
    let failed = step(
        "test",
        false,
        610,
        "error[E0308]: mismatched types\n  \u{2192} here",
    );
    let mut built = fork::BuildResult {
        merged: vec![4194],
        tip: "abc".into(),
        run: passes,
        left_out: vec![
            fork::LeftOutByBuild {
                number: 3666,
                why: fork::BuildBreak::Fails {
                    step: failed.clone(),
                },
            },
            fork::LeftOutByBuild {
                number: 3668,
                why: fork::BuildBreak::StackedOn { on: 3666 },
            },
            fork::LeftOutByBuild {
                number: 3667,
                why: fork::BuildBreak::Conflicts,
            },
        ],
        revision: None,
        stopped: false,
    };
    let place = |n: u64| {
        let c = report.change(n).unwrap();
        format!("#{n} ({} lane, place {})", c.lane.name(), c.rank)
    };
    let text = report::built_text(&built, &report);
    assert!(text.is_ascii());
    assert_eq!(
        text,
        format!(
            "Left out after building, 3:\n  {}: fails test on both runs when merged after the \
             pull requests above it, though those pass; after 10 min, 2 lines of output \
             shown:\n      | error[E0308]: mismatched types\n      |   -> here\n  {}: stacked \
             on #3666, which was left out\n  {}: its merge conflicts with the pull requests before \
             it\nBuilt: it passes check in 95 s, test in 62 min, doc-test in 3 h 0 min.\n",
            place(3666),
            place(3668),
            place(3667)
        )
    );
    // The revision fails the same step.
    built.left_out.clear();
    built.run = fork::Run {
        steps: vec![step("check", true, 5, ""), failed.clone()],
    };
    built.revision = Some(fork::Run {
        steps: vec![
            step("check", true, 5, ""),
            step("test", false, 30, "it fails"),
        ],
    });
    assert_eq!(
        report::built_text(&built, &report),
        format!(
            "The branch fails test, but {} ({}) itself fails it too, so the failure can't be \
             traced to any merge and no pull request is left out for it; after 30 s, 1 line of \
             output shown:\n      | it fails\n",
            report.rev,
            report.short_commit()
        )
    );
    // The revision fails an earlier step.
    built.revision = Some(fork::Run {
        steps: vec![step("check", false, 7, "it fails\nto check")],
    });
    assert_eq!(
        report::built_text(&built, &report),
        format!(
            "The branch fails test, but {} ({}) itself already fails check, an earlier step, \
             so the failure can't be traced to any merge and no pull request is left out for \
             it; after 7 s, 2 lines of output shown:\n      | it fails\n      \
             | to check\n",
            report.rev,
            report.short_commit()
        )
    );
}

#[test]
fn the_page_uses_the_targets_own_kinds_of_end_point() {
    let (report, views) = built(&[]);
    let html = report::html(&report, &views).unwrap();
    for wording in [
        "The end points (backends, examples, experiments and models) a pull request adds or edits",
        "The code's end points (backends, examples, experiments and models) by directory",
        "End points are the units that reach is counted in (backends, examples, experiments and models).",
    ] {
        assert!(html.contains(wording), "{wording}");
    }
    // Candle-specific wording appears only in Candle's own data, never in
    // the page's fixed text.
    for candle in ["change to Tensor::matmul", "such as a model", "by crate"] {
        assert!(!html.contains(candle), "{candle}");
    }
    // Kinds of end point are named as the target's config names them.
    let mut other = report;
    other.endpoints = [("bindings".to_string(), 3)].into();
    let html = report::html(&other, &views).unwrap();
    assert!(html.contains("The code's end points (bindings) by directory"));
    other.endpoints.clear();
    let html = report::html(&other, &views).unwrap();
    assert!(html.contains("The code's end points by directory"));
}

/// The report of every open pull request and its views, with each change
/// in `branches` merging into the branch given with it.
fn merging_into(branches: &[(u64, &str)]) -> (Report, Views) {
    built_merging_into(&[], &candle_config(), |_, _| {}, &[], branches)
}

#[test]
fn duplicates_on_another_branch_are_found_among_its_changes_alone() {
    // Give #3666 and #3667 each #3664's commits, as two backports of it
    // would have. On main, both are stacked on #3664 and share only its
    // work, so they aren't duplicates.
    let carry = |_: &mut Vec<Item>, git: &mut GitFixture| {
        let base = (git.facts.iter())
            .find(|f| f.number == 3664)
            .unwrap()
            .commits
            .clone();
        for facts in (git.facts.iter_mut()).filter(|f| [3666, 3667].contains(&f.number)) {
            facts.commits.splice(0..0, base.iter().cloned());
        }
    };
    let built = |branches: &[(u64, &str)]| {
        built_merging_into(&[], &candle_config(), carry, &[], branches).0
    };
    let pair = |report: &Report| {
        (report.duplicates.iter())
            .find(|d| d.pair == (3666, 3667))
            .map(|d| d.evidence.clone())
    };
    let on_main = built(&[]);
    assert_eq!(on_main.stack(3666).unwrap().bases, [3664]);
    assert_eq!(on_main.stack(3667).unwrap().bases, [3664]);
    assert_eq!(pair(&on_main), None);
    // On a release line, where #3664 isn't open, they share the same four
    // commits and are duplicates.
    let on_release = built(&[(3666, "release"), (3667, "release")]);
    assert_eq!(pair(&on_release), Some(vec![Evidence::SharedCommits(4)]));
}

#[test]
fn changes_on_another_branch_are_compared_only_with_changes_there() {
    let (on_main, _) = merging_into(&[]);
    let touching = |report: &Report, n: u64| {
        let duplicates = (report.duplicates.iter()).filter(|d| [d.pair.0, d.pair.1].contains(&n));
        let overlaps = (report.overlaps.iter()).filter(|o| [o.pair.0, o.pair.1].contains(&n));
        (duplicates.count(), overlaps.count())
    };
    let (duplicates, overlaps) = touching(&on_main, 4082);
    assert!(duplicates > 0 && overlaps > 0);
    assert!(on_main.stack(3668).is_some());

    // #4082 merges into a release line, while #4079, its duplicate,
    // doesn't. #3668 also merges into the release line, without the four
    // pull requests it is stacked on.
    let (mut report, views) = merging_into(&[(4082, "release"), (3668, "release")]);
    assert_eq!(touching(&report, 4082), (0, 0));
    assert!(report.stack(3668).is_none());
    assert!(!report.change(3664).unwrap().base_of.contains(&3668));
    let change = report.change(4082).unwrap();
    assert_eq!(change.branch.as_deref(), Some("release"));
    assert_eq!(report.change(4079).unwrap().branch, None);
    let html = report::html(&report, &views).unwrap();
    assert!(row(&html, 4082).contains(
        "merges into <code>release</code>, so it is compared with that branch instead of \
         <code>upstream/main</code>"
    ));
    assert!(
        report::text(&report).contains("merges into release, so it is compared with that branch")
    );
    // A plan merges onto the revision, so it leaves #4082 out.
    let relations = Relations::new(&report);
    let plan = together::plan(&report, &relations, &Scope::Chosen(vec![4079, 4082]));
    assert_eq!(
        why(&plan, 4082),
        Some(LeftOutReason::OtherBranch {
            branch: "release".into()
        })
    );
    assert!(!plan.left_out.iter().any(|l| l.number == 4079));
    // A branch name is escaped as text on the page, since git allows < and
    // & in branch names.
    let mut odd = plan.clone();
    for left in &mut odd.left_out {
        if let LeftOutReason::OtherBranch { branch } = &mut left.why {
            *branch = "x<b>&y".into();
        }
    }
    report.together = vec![odd];
    let html = report::html(&report, &views).unwrap();
    assert!(html.contains("merges into <code>x&lt;b&gt;&amp;y</code>, not the revision's branch"));
    assert!(!html.contains("x<b>"));

    // When all of them merge into the same branch, they are compared again.
    let all: Vec<(u64, &str)> = [4079, 4082, 3664, 3665, 3666, 3667, 3668]
        .into_iter()
        .map(|n| (n, "release"))
        .collect();
    let (together_on, _) = merging_into(&all);
    assert!(
        together_on
            .duplicates
            .iter()
            .any(|d| d.pair == (4079, 4082))
    );
    assert_eq!(together_on.stack(3668).unwrap().bases.len(), 4);
}

#[test]
fn changes_not_ready_wait_in_their_own_lane_and_descriptions_declare_stacks() {
    let text = format!(
        "{}\n[lanes.waiting]\ndrafts = true\nlabels = [\"awaiting-author\", \"WIP\"]\n\
         [stacks]\nphrases = [\"depends on\"]\n",
        without_fixes_first()
    );
    let edit = |items: &mut Vec<Item>, _: &mut GitFixture| {
        for item in items.iter_mut() {
            match item.number {
                // Label #3458 awaiting-author and make it declare that it is
                // built on the draft #3768, so it comes after it.
                3458 => {
                    item.labels.push("awaiting-author".into());
                    item.body = format!("{}\n- [ ] depends on: #3768", item.body);
                }
                // Once #3823 is made to declare that it is built on #3724, it
                // is no longer the same work.
                3823 => item.body = format!("{}\n- [ ] Depends on #3724", item.body),
                // #3520 shares no commits with #3236, and overlaps it until
                // it is made to declare that it is built on it.
                3520 => item.body = format!("{}\n- [ ] depends on #3236", item.body),
                // #4160 shares no commits with #3082, but is made to declare
                // that it is built on it. The line added for #3216 is
                // ticked, which means #3216 has merged, so it doesn't count.
                4160 => {
                    item.body = format!(
                        "{}\n\n- [ ] depends on: #3082\n- [x] depends on: #3216",
                        item.body
                    )
                }
                _ => {}
            }
        }
    };
    let (report, views) = built_editing(&[], &text, edit);
    let change = |n: u64| report.change(n).unwrap();

    // #3768 is the fixture's only draft. It comes before #3458, which is
    // stacked on it, but before no pull request that is ready.
    assert_eq!(report.lanes[&Lane::Waiting], [3768, 3458]);
    assert_eq!(change(3458).waiting, ["awaiting-author"]);
    assert_eq!(change(3768).waiting, ["draft"]);
    assert_eq!((change(3768).lane, change(3768).rank), (Lane::Waiting, 1));
    assert!(!change(3768).ahead_of_ready);
    assert_eq!(report.stack(3458).unwrap().bases, [3768]);
    assert!(report.stack(3823).unwrap().bases.contains(&3724));
    assert!(!report.duplicates_of(3823).any(|(n, _)| n == 3724));
    // Stacked on #3724, #3823 no longer conflicts with it, and #3520 no
    // longer overlaps #3236.
    assert!(!report.conflicts.of(3823).any(|(n, _)| n == 3724));
    assert!(!change(3823).conflicts.contains(&3724));
    assert_eq!(report.stack(3520).unwrap().bases, [3236]);
    assert!(!report.overlaps_of(3520).any(|(n, _)| n == 3236));
    for lane in Lane::REVIEW {
        let numbers = report.lanes.get(&lane).map_or(&[][..], Vec::as_slice);
        assert!(!numbers.contains(&3458) && !numbers.contains(&3768));
    }
    assert!(
        report
            .changes
            .iter()
            .all(|c| c.waiting.is_empty() == (c.lane != Lane::Waiting))
    );
    assert_eq!(report.lanes_shown(), Lane::ALL);

    // #4160 is stacked on #3082 alone. Since it contains none of #3082's
    // commits, its size is still its whole diff.
    let stack = report.stack(4160).unwrap();
    assert_eq!(stack.bases, [3082]);
    assert!(!change(4160).own_commits);
    assert_eq!(change(3082).base_of, [4160]);
    assert!(report.stack(3216).is_none() && change(3216).base_of.is_empty());
    assert!(report.series.contains(&vec![3082, 4160]));
    if change(3082).lane == change(4160).lane {
        assert!(change(3082).rank < change(4160).rank);
    }

    let text_report = report::text(&report);
    assert!(text_report.contains(
        "waiting: a draft, or one labeled awaiting-author or WIP isn't ready for review, and \
         goes to the waiting lane"
    ));
    assert!(text_report.contains("lane waiting, place 1 of 2, score"));
    assert!(text_report.contains("; waiting: awaiting-author\n"));
    let lanes_line = text_report
        .lines()
        .find(|l| l.starts_with("lanes: "))
        .unwrap();
    assert!(lanes_line.ends_with(", waiting 2"), "{lanes_line}");

    let csv = report::csv(&report);
    let header = fields(csv.lines().next().unwrap());
    let at = |name: &str| header.iter().position(|c| c == name).unwrap();
    let line = csv
        .lines()
        .find(|l| fields(l)[at("number")] == "3458")
        .unwrap();
    assert_eq!(fields(line)[at("lane")], "waiting");
    assert_eq!(fields(line)[at("waiting")], "awaiting-author");

    let html = report::html(&report, &views).unwrap();
    let data = rows_data(&html);
    assert_eq!(
        data["purpose"]["waiting"],
        "Not ready: waiting on the author, another pull request or a decision."
    );
    assert!(html.contains(
        " A draft, or one labeled awaiting-author or WIP isn&#39;t ready for review, so it goes \
         to the waiting lane regardless of risk."
    ));
    assert!(html.contains(", 2 waiting on their authors or other work.</p>"));
    assert!(html.contains("; and waiting, for work that isn&#39;t ready."));
    assert!(row(&html, 3458).contains("in the waiting lane: awaiting-author"));
    assert!(row(&html, 3768).contains("in the waiting lane: draft; a draft"));
    assert!(
        html.contains("on a line starting with &quot;depends on&quot; with its checkbox unticked")
    );
    // The overview lists no first reviews for the waiting lane.
    assert!(!html.contains("<a href=\"#lane-waiting\">Waiting lane</a>"));
    assert_eq!(views.lanes[&Lane::Waiting], 2);
    assert_eq!(views.prs[&3458].waiting, ["awaiting-author"]);

    let counts = history::counts(&report).unwrap();
    assert!(counts.contains(&("waiting".to_string(), "2".to_string())));
    assert!(
        together::lanes(&report, 5)
            .iter()
            .all(|scope| !matches!(scope, Scope::Lane(Lane::Waiting, _)))
    );
    // A topic's plan doesn't consider pull requests in the waiting lane, as
    // the page says; a chosen one that waits is left out with the reason,
    // as a draft is.
    let relations = Relations::new(&report);
    let topic = Scope::Topic("model-abstraction/kv-cache".into(), 12);
    let plan = together::plan(&report, &relations, &topic);
    assert_eq!(plan.considered, [3236, 4113, 3684, 3665]);
    let plan = together::plan(&report, &relations, &Scope::Chosen(vec![3236, 3458]));
    assert_eq!(
        why(&plan, 3458),
        Some(LeftOutReason::Waiting {
            reasons: vec!["awaiting-author".into()]
        })
    );
    assert!(html.contains(" Pull requests in the waiting lane are not considered."));
    let json = report.json().unwrap();
    assert!(json.contains("\"waiting\": [\n        \"awaiting-author\"\n      ]"));

    // Without `[lanes.waiting]`, no pull request waits and no waiting lane
    // is shown.
    let (plain, plain_views) = built_editing(&[], &without_fixes_first(), edit);
    assert!(plain.changes.iter().all(|c| c.waiting.is_empty()));
    assert_eq!(plain.lanes_shown(), Lane::REVIEW);
    assert!(!plain.lanes.contains_key(&Lane::Waiting));
    assert!(!plain_views.lanes.contains_key(&Lane::Waiting));
    let html = report::html(&plain, &plain_views).unwrap();
    assert!(!html.contains("lane-waiting") && !html.contains("waiting lane"));
    let relations = Relations::new(&plain);
    let topic = Scope::Topic("model-abstraction/kv-cache".into(), 12);
    let plan = together::plan(&plain, &relations, &topic);
    assert_eq!(plan.considered, [3236, 4113, 3684, 3665, 3768]);
    assert!(!html.contains("&quot;depends on&quot;"));
    assert!(!report::text(&plain).contains("waiting"));
    assert!(!plain.json().unwrap().contains("\"waiting\""));
    assert!(
        !history::counts(&plain)
            .unwrap()
            .iter()
            .any(|(c, _)| c == "waiting")
    );
    assert!(plain.duplicates_of(3823).any(|(n, _)| n == 3724));
    assert!(plain.conflicts.of(3823).any(|(n, _)| n == 3724));
    assert!(plain.change(3823).unwrap().conflicts.contains(&3724));
    assert!(plain.overlaps_of(3520).any(|(n, _)| n == 3236));
    // Without a phrase to declare it, #4160 isn't stacked either.
    assert!(plain.stack(4160).is_none());
    assert_eq!(plain.change(4160).unwrap().size, change(4160).size);

    // A target that defines what makes a change wait shows the lane even
    // when nothing waits.
    let none_wait = format!("{}\n[lanes.waiting]\nlabels = [\"WIP\"]\n", candle_config());
    let (quiet, quiet_views) = built_editing(&[], &none_wait, |_, _| {});
    assert_eq!(quiet.lanes_shown(), Lane::ALL);
    assert!(!quiet.lanes.contains_key(&Lane::Waiting));
    assert_eq!(quiet_views.lanes[&Lane::Waiting], 0);
    let html = report::html(&quiet, &quiet_views).unwrap();
    assert!(rows_data(&html)["purpose"].get("waiting").is_some());
}

#[test]
fn a_target_without_fixes_or_claims_orders_as_before_them() {
    let (report, _) = built_from(&[], &without_fixes_or_claims());
    assert!(!report.rules.grades_fixes && !report.rules.reads_claims);
    assert!((report.changes.iter()).all(|change| change.fix.is_none() && change.claims.is_none()));
    // The order of these fixtures before fixes and claims were added.
    let before = BTreeMap::from([
        (
            Lane::Fast,
            vec![4036, 4137, 3576, 3646, 3610, 3520, 3236, 3666],
        ),
        (
            Lane::Standard,
            vec![
                3082, 3724, 3526, 3823, 3613, 4059, 2998, 4113, 4082, 4079, 3612, 3682, 3741, 3684,
                3624, 3722, 3664, 4060, 3482, 3665, 3667, 3723, 3668, 3521, 3458, 3325, 3466, 3450,
                3797, 3768,
            ],
        ),
        (
            Lane::Careful,
            vec![2745, 3379, 4110, 4160, 3216, 3424, 3801, 3974],
        ),
    ]);
    assert_eq!(report.lanes, before);
    // Finding fixes and reading claims change no place or score until fixes
    // come first.
    let graded = built_from(&[], &without_fixes_first()).0;
    assert!(graded.changes.iter().any(|change| change.fix.is_some()));
    assert!(graded.changes.iter().all(|change| change.claims.is_some()));
    assert_eq!(graded.lanes, before);
    for change in &report.changes {
        assert_eq!(graded.change(change.number).unwrap().score, change.score);
    }
}

#[test]
fn fixes_of_breakage_or_worse_come_first_in_their_lane() {
    let report = report();
    let rank = Config::parse(&candle_config()).unwrap().rank;
    let fix = |n: u64| report.change(n).unwrap().fix.map(|fix| fix.severity);
    let lane = |lane: Lane| report.lanes[&lane].as_slice();
    // Three fixes of wrong results, ahead of the two bumps of minijinja
    // that were first. #3576 fixes error handling, which doesn't come
    // first, so it keeps its place after the bumps.
    assert_eq!(fix(3520), Some(Severity::WrongResults));
    assert_eq!(
        lane(Lane::Fast),
        [3520, 3646, 3610, 4036, 4137, 3576, 3236, 3666]
    );
    assert_eq!(fix(3576), Some(Severity::ErrorHandling));
    // #3526 fixes the gradients of RmsNorm and reaches 82 end points, so it
    // is first in the standard lane, where it was third. The members of its
    // cluster of duplicates follow it, though they aren't fixes.
    assert_eq!(fix(3526), Some(Severity::WrongResults));
    assert_eq!(lane(Lane::Standard)[..5], [3526, 3724, 3823, 3613, 4059]);
    assert!(fix(3724).is_none());
    // A fix of breakage comes before #3082, which was first.
    assert_eq!(fix(3741), Some(Severity::Breaks));
    let place = |n: u64| report.change(n).unwrap().rank;
    assert!(place(3741) < place(3082));
    // A fix's score is the product of the usual factors, times its
    // severity's weight and (1 + blast radius)^r.
    let change = report.change(3741).unwrap();
    let product = order::score(
        change.votes.total(),
        change.conflicts.len(),
        change.replaced,
        change.size.hours,
        &rank,
    );
    let radius = change.radius() as f64;
    assert_eq!(radius, 43.0);
    assert_eq!(
        change.score,
        product * rank.severity.breaks * (1.0 + radius).powf(rank.radius)
    );
}

#[test]
fn every_format_shows_a_fix_and_what_its_description_says() {
    let (report, views) = views();
    let html = report::html(&report, &views).unwrap();
    // The row of #3526 shows what it fixes, how far it reaches, and what its
    // description says, and its place gives the fix as the reason.
    let all: Vec<String> = rows(&html).into_values().collect();
    let all = all.join("\n");
    let row = row(&html, 3526);
    assert!(row.starts_with("Fixes wrong results - "), "{row}");
    assert!(row.contains(
        "<dt>Fix</dt><dd>Fixes wrong results.</dd><dt>Claims</dt><dd>The description mentions \
         a benchmark and says tests were run or added.</dd>"
    ));
    assert!(row.contains(", x 8 for wrong results x (1 + 82 end points)"));
    assert!(row.contains(
        "it fixes wrong results, and fixes of breakage or worse come first in their lane"
    ));
    // A change that isn't a fix shows only its claims.
    // A change that isn't a fix shows only what its description says, and
    // a fix whose title gives no severity shows where its severity came from.
    assert!(all.contains(
        "<dt>Claims</dt><dd>The description says &quot;3.5x faster&quot;, &quot;9 -&gt; 32 \
         tok/s&quot; and &quot;from ~9 tok/s to ~32 tok/s&quot; and mentions M1; no \
         benchmark.</dd>"
    ));
    assert!(all.contains(
        "<dt>Fix</dt><dd>Fixes error handling, according to its description.</dd><dt>Claims\
         </dt><dd>The description mentions A6000; no benchmark.</dd>"
    ));
    assert!(html.contains("<dt id=\"term-fixes\">Fixes and severity</dt>"));
    assert!(html.contains("<dt id=\"term-claims\">What the description says</dt>"));
    assert!(html.contains(
        "Fixes of breakage or worse come first in their lane, before the other pull requests"
    ));

    let text = report::text(&report);
    let place = (text.lines())
        .find(|line| line.contains("lane standard, place 1 of 30, score "))
        .unwrap();
    assert!(place.ends_with(
        "; it fixes wrong results, and fixes of breakage or worse come first in their lane"
    ));
    assert!(text.contains("       Fixes wrong results. Its blast radius is 82 end points."));

    let csv = report::csv(&report);
    let mut lines = csv.lines();
    assert!(lines.next().unwrap().ends_with(
        "fix_severity,fix_severity_from,claimed_speed,claimed_slower,claimed_unchanged,\
         claimed_hardware,claimed_benchmark,claimed_tests,tag,line,gist,summary"
    ));
    let row = lines.find(|line| line.contains(",3526,")).unwrap();
    assert!(
        row.ends_with(",wrong-results,title,,no,no,,yes,yes,,,,"),
        "{row}"
    );

    let json = serde_json::to_value(&report).unwrap();
    let change = (json["changes"].as_array().unwrap().iter())
        .find(|change| change["number"] == 3526)
        .unwrap();
    assert_eq!(change["fix"]["severity"], "wrong-results");
    assert_eq!(change["fix"]["from"], "title");
    assert_eq!(change["claims"]["benchmark"], true);
    assert_eq!(change["claims"]["speed"], serde_json::json!([]));

    let relations = Relations::new(&report);
    let related = Related::new(&report, &relations, &[3646], None);
    let text = report::related_text(&related, &report);
    for line in [
        "  lane fast, place 2 of 8 in review order; it fixes wrong results, and fixes of breakage \
         or worse come first in their lane",
        "  Fixes wrong results. Its blast radius is 1 end point.",
        "    #3610 Fix Qwen3 causal mask for batch size > 1 [fast lane, place 3, fixes wrong \
         results,",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
}

#[test]
fn pull_requests_that_may_close_are_filed_under_their_strongest_reason() {
    let report = report();
    let reason = |number: u64| {
        report
            .change(number)
            .unwrap_or_else(|| panic!("no #{number}"))
            .may_close
            .as_ref()
            .map(|m| m.name())
    };
    // #3646 fixes #3582, which is closed.
    assert_eq!(reason(3646), Some("superseded"));
    assert!(matches!(
        &report.change(3576).unwrap().may_close,
        Some(MayClose::Duplicate { .. })
    ));
    assert_eq!(reason(3466), Some("unrequested"));
    // A fix is never closed for being quiet or unrequested.
    for change in &report.changes {
        if change.fix.is_some() {
            assert!(
                !matches!(reason(change.number), Some("abandoned" | "unrequested")),
                "#{}",
                change.number
            );
        }
    }
    let (report, views) = views();
    let html = report::html(&report, &views).unwrap();
    let at = html.find("<section id=\"close-unrequested\"").unwrap();
    let tab = &html[at..at + html[at..].find("</section>").unwrap()];
    assert!(tab.contains("<a class=\"title\" href=\"#pr-3466\">"));
    assert!(tab.contains("not a fix, no votes or issue"));
}

#[test]
fn plans_list_the_work_they_bear_on_and_close_only_what_is_in_the_way() {
    let mut report = report();
    let config: Config = toml::from_str(&candle_config()).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let items = Fixture::load(&root.join("tests/fixtures/huggingface-candle.json")).unwrap();
    // A change whose files are not all listed may change something shared.
    let mut partial = report_of(&[]);
    partial
        .changes
        .iter_mut()
        .find(|c| c.number == 3236)
        .unwrap()
        .file_count += 100;
    partial.apply_plans(&config.plans, &items.items);
    assert_eq!(partial.plans[0].changes, [3666]);
    // A stronger reason is kept.
    let earlier = MayClose::Duplicate { earlier: vec![1] };
    report
        .changes
        .iter_mut()
        .find(|c| c.number == 3666)
        .unwrap()
        .may_close = Some(earlier.clone());
    report.apply_plans(&config.plans, &items.items);
    let plan = |number: u64| report.plans.iter().find(|p| p.number == number).unwrap();
    let reason = |number: u64| report.change(number).unwrap().may_close.clone();
    // #3236 adds a KV cache to Qwen2 alone, and nothing shared.
    assert_eq!(plan(4346).changes, [3236, 3666]);
    assert_eq!(reason(3236), Some(MayClose::Covered { plan: 4346 }));
    assert_eq!(reason(3666), Some(earlier));
    // #3526 fixes RmsNorm's backward pass: wanted before the revamp, and
    // not closed for it.
    assert_eq!(plan(3467).changes, [3526]);
    assert!(report.change(3526).unwrap().fix.is_some());
    assert_eq!(reason(3526), None);
    // Backends are listed to pick one, not closed.
    assert_eq!(plan(1810).changes, [4110]);
    assert_eq!(plan(344).changes, [3379]);
    assert_eq!(reason(3379), None);
    assert_eq!(report.change(3379).unwrap().plans, [344]);
}
