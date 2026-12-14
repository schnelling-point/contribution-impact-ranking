//! A local branch that isn't a pull request yet, turned into the pull
//! request it would open, so that the report can say where it would rank
//! and what open work it relates to. It is reported as change #0, a number
//! no pull request has.

use std::path::Path;
use std::sync::LazyLock;

use anyhow::{Context, Result, bail};
use jiff::Timestamp;
use regex::Regex;

use crate::local;
use crate::model::{Change, Commit, Item, ItemKind, ItemRef, ItemState};
use crate::relations;
use crate::repo::{self, Branch, WorkClone};

/// The number a branch checked as a pull request is reported under.
pub const NUMBER: u64 = 0;

/// The title and body the pull request would have. Either one left out is
/// filled in as GitHub would: the title is the commit's subject when there
/// is one commit, and otherwise the branch's name (or the first commit's
/// subject, when a commit is given rather than a branch); the body is the
/// commit messages without their subject lines, where "Fixes #12" links
/// the issue it fixes.
#[derive(Debug, Clone, Default)]
pub struct Proposal {
    pub title: Option<String>,
    pub body: Option<String>,
}

/// A branch to check as the pull request it would open.
#[derive(Debug, Clone, Default)]
pub struct ProposedBranch {
    /// A branch or commit of the local clone; HEAD by default.
    pub head: Option<String>,
    /// An open pull request to check as if it hadn't been opened yet. It is
    /// left out of the open work, its head is the branch to check unless
    /// `head` gives another, and its title and body aren't used: the check
    /// sees only what its author had before writing them.
    pub instead_of: Option<u64>,
    pub proposal: Proposal,
}

/// What a branch is compared with.
pub struct Base<'a> {
    /// `owner/name`.
    pub repo: &'a str,
    /// The revision, as given.
    pub rev: &'a str,
    /// The revision's commit in the work clone.
    pub commit: &'a str,
    /// Where pull requests' heads are fetched from.
    pub url: &'a str,
}

/// Adds the branch that `proposing` gives, from the local clone at
/// `clone`, to `items` as the open pull request it would be, opened at
/// `now`. Returns which change to ask about: [`NUMBER`] together with the
/// branch, or an open pull request's number alone.
///
/// A branch whose head is an open pull request's head is that pull
/// request, unless a title or body is given for it. A branch is also that
/// pull request, as it will be, when it is the pull request's own branch
/// at another head: it has the same name and shares a commit with the pull
/// request that the revision lacks, whether it has commits added, is
/// behind, or was amended. So is a branch at a pull request's head that is
/// given a title or body. Such a branch is checked in the pull request's
/// place, with the pull request's title, body and creation time unless
/// they are given, so that the pull request doesn't show up as other open
/// work. Any other branch is new.
///
/// In a pull request's place, the branch is that pull request except for
/// its commits: it has the pull request's author, labels, votes and draft
/// state, and the issues it closes unless a body is given. In place of the
/// pull request given with `--instead-of`, it has none of that, only its
/// creation time: it is the pull request as it was before it was opened.
///
/// The heads of the pull requests it may be checked in place of are
/// fetched first, if the work clone lacks them.
pub fn propose(
    work: &WorkClone,
    clone: &Path,
    base: &Base,
    items: &mut Vec<Item>,
    proposing: &ProposedBranch,
    now: Timestamp,
) -> Result<(u64, Option<relations::Branch>)> {
    let open = |item: &Item| item.kind == ItemKind::Change && item.state == ItemState::Open;
    let given = proposing.proposal.title.is_some() || proposing.proposal.body.is_some();
    // The branch's name as given, its head commit, its branch name (if
    // any), and the open pull request it is checked in place of (if any).
    let (name, head, branch_name, replaced) = match proposing.instead_of {
        Some(number) => {
            let Some(at) = items.iter().position(|i| open(i) && i.number == number) else {
                bail!("#{number} is not an open pull request in the snapshot");
            };
            let item = items.remove(at);
            fetch_heads(work, base.url, &[&item]);
            let head = match &proposing.head {
                Some(head) => repo::resolve_commit(clone, head)?,
                None => {
                    let recorded = recorded(&item).to_string();
                    match work.present(&[recorded.as_str()])?.contains(&recorded) {
                        true => recorded,
                        false => work
                            .commit_of(&format!("refs/pull/{number}"))?
                            .with_context(|| {
                                format!(
                                    "#{number}'s head isn't in {}, nor could it be fetched",
                                    work.path().display()
                                )
                            })?,
                    }
                }
            };
            // The pull request's branch name, from which GitHub would title
            // it.
            let branch_name = item.change.as_ref().map(|c| c.head_ref.clone());
            (format!("#{number}'s head"), head, branch_name, Some(item))
        }
        None => {
            let spec = proposing.head.clone().unwrap_or_else(|| "HEAD".into());
            let head = repo::resolve_commit(clone, &spec)?;
            let branch_name = repo::branch_name(clone, &spec)?;
            let name = branch_name.clone().unwrap_or(spec);
            let at_head = items.iter().position(|i| open(i) && recorded(i) == head);
            let named = |i: &Item| {
                open(i) && i.change.as_ref().map(|c| &c.head_ref) == branch_name.as_ref()
            };
            let its_own = || {
                let candidates: Vec<&Item> = items.iter().filter(|i| named(i)).collect();
                fetch_heads(work, base.url, &candidates);
                items.iter().position(|i| {
                    named(i)
                        && work
                            .share_work(recorded(i), &head, base.commit)
                            .unwrap_or(false)
                })
            };
            match at_head {
                Some(at) if !given => {
                    eprintln!("{name} is the head of #{}", items[at].number);
                    return Ok((items[at].number, None));
                }
                Some(at) => {
                    let item = items.remove(at);
                    (name, head, branch_name, Some(item))
                }
                None => match its_own() {
                    Some(at) => {
                        let item = items.remove(at);
                        eprintln!(
                            "{name} is the branch of #{n} but at a different commit; checking \
                             it in place of #{n}",
                            n = item.number
                        );
                        (name, head, branch_name, Some(item))
                    }
                    None => (name, head, branch_name, None),
                },
            }
        }
    };
    // The work clone has every commit that is on a ref of the local clone,
    // so a head it lacks is on no branch or tag.
    if work.commit_of(&head)?.is_none() {
        bail!(
            "{name} ({head}) is on no branch or tag of {}",
            clone.display()
        );
    }
    let Some(branch) = work.branch(&head, base.commit)? else {
        bail!("{name} shares no history with {}", base.rev);
    };
    if branch.commits.is_empty() {
        bail!("{name} has no commits that {} lacks", base.rev);
    }
    // In a pull request's place, the branch was opened when the pull
    // request was, and keeps its title and body unless they are given, or
    // `--instead-of` asks for the pull request as it was before they were
    // written.
    let mut proposal = proposing.proposal.clone();
    let mut at = now;
    if let Some(item) = &replaced {
        at = item.created_at;
        if proposing.instead_of.is_none() {
            proposal.title.get_or_insert_with(|| item.title.clone());
            proposal.body.get_or_insert_with(|| item.body.clone());
        }
    }
    let commits = branch.commits.len();
    let mut checked = self::item(
        base.repo,
        base.rev,
        &name,
        branch_name.as_deref(),
        &branch,
        &proposal,
        at,
    );
    if let (Some(pr), None) = (&replaced, proposing.instead_of) {
        let body_given = proposing.proposal.body.is_some();
        as_pull_request(&mut checked, pr, body_given, now);
    }
    items.push(checked);
    let branch = relations::Branch {
        name,
        head,
        commits,
        in_place_of: replaced.map(|item| item.number),
    };
    Ok((NUMBER, Some(branch)))
}

/// Turns `checked`, the branch being checked in a pull request's place,
/// into that pull request as updated at `now`. Everything the branch
/// doesn't change comes from the pull request, including the issues GitHub
/// links it to (some linked by hand, not through its body), unless the
/// branch is given a body.
fn as_pull_request(checked: &mut Item, pr: &Item, body_given: bool, now: Timestamp) {
    checked.url = pr.url.clone();
    checked.author = pr.author.clone();
    checked.labels = pr.labels.clone();
    checked.thumbs_up = pr.thumbs_up;
    checked.comment_count = pr.comment_count;
    checked.updated_at = now;
    if let (Some(change), Some(of_pr)) = (checked.change.as_mut(), pr.change.as_ref()) {
        change.draft = of_pr.draft;
        change.head_repo = of_pr.head_repo.clone();
        if !body_given {
            change.closes = of_pr.closes.clone();
        }
    }
}

/// Fetches the recorded heads of `prs` that the work clone lacks, as the
/// report would. A head that can't be fetched is skipped, with a warning
/// that says why.
fn fetch_heads(work: &WorkClone, url: &str, prs: &[&Item]) {
    let heads: Vec<&str> = prs.iter().map(|item| recorded(item)).collect();
    let present = match work.present(&heads) {
        Ok(present) => present,
        Err(error) => return eprintln!("warning: {error:#}"),
    };
    let wanted: Vec<(String, String)> = prs
        .iter()
        .filter(|item| !present.contains(recorded(item)))
        .map(|item| {
            (
                format!("refs/pull/{}/head", item.number),
                local::head_ref(item.number),
            )
        })
        .collect();
    if wanted.is_empty() {
        return;
    }
    eprintln!(
        "fetching the heads of {} pull request{} into {}",
        wanted.len(),
        if wanted.len() == 1 { "" } else { "s" },
        work.path().display()
    );
    let fetched = work.fetch(url, &wanted);
    if let Some(error) = fetched.error {
        eprintln!("warning: {error}");
    }
    for reference in fetched.failed {
        eprintln!("warning: {reference} isn't on {url}");
    }
}

/// `branch`, which has at least one commit, as an open pull request of
/// `repo` into `rev`, opened at `at`. `name` is its head as given, and
/// `branch_name` is its branch's name, if it has one.
pub fn item(
    repo: &str,
    rev: &str,
    name: &str,
    branch_name: Option<&str>,
    branch: &Branch,
    proposal: &Proposal,
    at: Timestamp,
) -> Item {
    let title =
        proposal
            .title
            .clone()
            .unwrap_or_else(|| match (branch.commits.as_slice(), branch_name) {
                ([only], _) => only.subject.clone(),
                (_, Some(name)) => humanized(name),
                (all, None) => all.first().map_or(String::new(), |c| c.subject.clone()),
            });
    let bodies: Vec<&str> = branch
        .commits
        .iter()
        .map(|c| c.body.as_str())
        .filter(|body| !body.is_empty())
        .collect();
    let head = branch.commits.last().map_or("", |c| c.sha.as_str());
    let body = proposal.body.clone().unwrap_or_else(|| bodies.join("\n\n"));
    let closes = closes(&body, repo);
    Item {
        repo: repo.to_string(),
        number: NUMBER,
        kind: ItemKind::Change,
        url: String::new(),
        title,
        body,
        author: None,
        state: ItemState::Open,
        state_reason: None,
        created_at: at,
        updated_at: at,
        closed_at: None,
        labels: Vec::new(),
        thumbs_up: 0,
        comment_count: 0,
        change: Some(Change {
            draft: false,
            merged_at: None,
            base_ref: rev.to_string(),
            base_sha: branch.base.clone(),
            head_ref: branch_name.unwrap_or(name).to_string(),
            head_sha: head.to_string(),
            head_repo: None,
            additions: branch.files.iter().map(|f| f.additions).sum(),
            deletions: branch.files.iter().map(|f| f.deletions).sum(),
            file_count: branch.files.len() as u64,
            commit_count: branch.commits.len() as u64,
            files: branch.files.clone(),
            commits: branch
                .commits
                .iter()
                .map(|c| Commit {
                    sha: c.sha.clone(),
                    headline: c.subject.clone(),
                    author: None,
                    authored_at: c.authored_at,
                })
                .collect(),
            closes,
        }),
    }
}

/// The title GitHub gives a pull request from its branch's name:
/// `cpu-flash_kv` becomes "Cpu flash kv".
fn humanized(name: &str) -> String {
    let spaced = name.replace(['-', '_'], " ");
    let mut chars = spaced.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// A closing keyword right before an issue: `Fixes #12`, `closes
/// owner/name#12`, `Resolves https://github.com/owner/name/issues/12`.
static CLOSES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?):?\s+(?:https://github\.com/([\w.-]+/[\w.-]+)/issues/|([\w.-]+/[\w.-]+)?#)(\d+)\b",
    )
    .unwrap()
});

/// The issues a pull request with `body` closes, as GitHub links them:
/// each needs a closing keyword right before it, so "Fixes #12" links #12
/// and "Fixes the crash in #12" doesn't.
fn closes(body: &str, repo: &str) -> Vec<ItemRef> {
    let mut found: Vec<ItemRef> = Vec::new();
    for caps in CLOSES.captures_iter(body) {
        let repo = caps
            .get(1)
            .or_else(|| caps.get(2))
            .map_or(repo, |m| m.as_str());
        let Ok(number) = caps[3].parse() else {
            continue;
        };
        let issue = ItemRef {
            repo: repo.to_string(),
            number,
        };
        if !found.contains(&issue) {
            found.push(issue);
        }
    }
    found
}

/// The head commit the snapshot records for a pull request.
fn recorded(item: &Item) -> &str {
    item.change.as_ref().map_or("", |c| c.head_sha.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixes::{Finder, How};
    use crate::model::{ChangedFile, FileStatus};
    use crate::repo::BranchCommit;

    fn branch() -> Branch {
        let commit = |sha: &str, subject: &str, body: &str| BranchCommit {
            sha: sha.into(),
            subject: subject.into(),
            body: body.into(),
            authored_at: Timestamp::UNIX_EPOCH,
        };
        Branch {
            base: "b".into(),
            commits: vec![
                commit("1", "Add the Vulkan backend", "Fixes #1810."),
                commit("2", "Tidy", ""),
                commit("3", "Test it", "Also closes #3272"),
            ],
            files: vec![
                ChangedFile {
                    path: "candle-core/src/vulkan.rs".into(),
                    status: FileStatus::Added,
                    additions: 120,
                    deletions: 0,
                },
                ChangedFile {
                    path: "candle-core/src/lib.rs".into(),
                    status: FileStatus::Modified,
                    additions: 2,
                    deletions: 1,
                },
            ],
        }
    }

    #[test]
    fn a_branch_is_an_open_pull_request_numbered_zero() {
        let at = Timestamp::from_second(1_800_000_000).unwrap();
        let item = item(
            "huggingface/candle",
            "upstream/main",
            "abc123",
            None,
            &branch(),
            &Proposal::default(),
            at,
        );
        assert_eq!(item.number, NUMBER);
        assert_eq!(item.state, ItemState::Open);
        assert_eq!(item.title, "Add the Vulkan backend");
        assert_eq!(item.body, "Fixes #1810.\n\nAlso closes #3272");
        assert_eq!(item.created_at, at);
        let change = item.change.as_ref().unwrap();
        assert_eq!(change.head_sha, "3");
        assert_eq!(change.base_sha, "b");
        assert_eq!(change.head_ref, "abc123");
        assert_eq!((change.additions, change.deletions), (122, 1));
        assert_eq!((change.file_count, change.commit_count), (2, 3));
        assert!(!change.is_truncated());
        // The issues its commit messages say it fixes, as a pull request's
        // body would.
        let fixes: Vec<(u64, How)> = Finder::new("huggingface/candle")
            .fixes(&item, |_| true)
            .iter()
            .map(|f| (f.issue.number, f.how))
            .collect();
        assert_eq!(fixes, [(1810, How::Closes), (3272, How::Closes)]);
        let closes: Vec<u64> = change.closes.iter().map(|i| i.number).collect();
        assert_eq!(closes, [1810, 3272]);

        // A given title and body become the pull request's.
        let proposal = Proposal {
            title: Some("Vulkan backend".into()),
            body: Some("Part of #1810".into()),
        };
        let item = super::item(
            "r",
            "main",
            "HEAD",
            Some("vulkan"),
            &branch(),
            &proposal,
            at,
        );
        assert_eq!(item.title, "Vulkan backend");
        assert_eq!(item.body, "Part of #1810");
        let change = item.change.unwrap();
        assert!(change.closes.is_empty());
        assert_eq!(change.head_ref, "vulkan");

        // As GitHub titles it: from the branch's name when there are
        // several commits, and from the commit's subject when there is one.
        let none = Proposal::default();
        let named = |branch: &Branch, name| {
            super::item("r", "main", "HEAD", Some(name), branch, &none, at).title
        };
        assert_eq!(
            named(&branch(), "cpu-optimized/flash_kv"),
            "Cpu optimized/flash kv"
        );
        let mut one = branch();
        one.commits.truncate(1);
        assert_eq!(named(&one, "vulkan"), "Add the Vulkan backend");
    }

    #[test]
    fn a_pull_requests_own_branch_is_checked_in_its_place() {
        use crate::repo::testing::{commit, git, write};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("clone");
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        write(&root, "a.rs", "fn a() {}\n");
        let main = commit(&root, "base");
        // #42 is `topic` at its second commit; the third commit is only
        // local.
        git(&root, &["checkout", "-q", "-b", "topic"]);
        write(&root, "b.rs", "fn b() {}\n");
        let one = commit(&root, "one");
        write(&root, "c.rs", "fn c() {}\n");
        let two = commit(&root, "two");
        // `other` builds on #42's head: work stacked on it.
        git(&root, &["checkout", "-q", "-b", "other"]);
        write(&root, "d.rs", "fn d() {}\n");
        commit(&root, "four");
        git(&root, &["checkout", "-q", "topic"]);
        write(&root, "e.rs", "fn e() {}\n");
        commit(&root, "three");
        // A branch behind its pull request, one amended since it was
        // pushed, and one that shares only a name with its pull request.
        git(&root, &["checkout", "-q", "-b", "behind", &one]);
        git(&root, &["checkout", "-q", "-b", "amended", &one]);
        write(&root, "c.rs", "fn c2() {}\n");
        commit(&root, "two, amended");
        git(&root, &["checkout", "-q", "-b", "fresh", &main]);
        write(&root, "f.rs", "fn f() {}\n");
        commit(&root, "fresh");
        git(&root, &["checkout", "-q", "topic"]);
        // #46's head is a commit on top of `two` that only the source has.
        let source = dir.path().join("source");
        git(
            dir.path(),
            &["clone", "-q", root.to_str().unwrap(), "source"],
        );
        git(&source, &["checkout", "-q", "-b", "pushed", &two]);
        write(&source, "g.rs", "fn g() {}\n");
        let pushed = commit(&source, "pushed");
        git(&source, &["update-ref", "refs/pull/46/head", &pushed]);
        // #47's head is another such commit.
        git(&source, &["checkout", "-q", "-b", "later", &two]);
        write(&source, "h.rs", "fn h() {}\n");
        let later = commit(&source, "later");
        git(&source, &["update-ref", "refs/pull/47/head", &later]);
        // Locally, `pushed` is behind #46's head.
        git(&root, &["branch", "-q", "pushed", &one]);
        let work = WorkClone::open(&dir.path().join("work.git"), &root).unwrap();
        let opened = Timestamp::from_second(1_700_000_000).unwrap();
        let now = Timestamp::from_second(1_800_000_000).unwrap();
        // Each pull request is at `two`, on a branch with the given name.
        let pr_of = |number: u64, branch_name: &str| {
            let branch = work.branch(&two, &main).unwrap().unwrap();
            let none = Proposal::default();
            let name = Some(branch_name);
            let mut pr = item("o/n", "main", "", name, &branch, &none, opened);
            pr.number = number;
            pr.title = "Add b and c".into();
            pr.body = "Fixes #7".into();
            // What GitHub has, including #8, linked by hand rather than by
            // the body.
            pr.author = Some("author".into());
            pr.labels = vec!["bug".into()];
            pr.thumbs_up = 5;
            pr.comment_count = 3;
            let change = pr.change.as_mut().unwrap();
            change.draft = true;
            change.closes = [7, 8]
                .map(|number| ItemRef {
                    repo: "o/n".into(),
                    number,
                })
                .to_vec();
            pr
        };
        let pr = pr_of(42, "topic");
        let base = Base {
            repo: "o/n",
            rev: "main",
            commit: &main,
            url: source.to_str().unwrap(),
        };
        let check = |proposing: ProposedBranch| {
            let mut items = vec![pr.clone()];
            let (number, branch) =
                propose(&work, &root, &base, &mut items, &proposing, now).unwrap();
            (number, branch, items)
        };
        let ours = |items: &[Item]| items.iter().find(|i| i.number == NUMBER).cloned();

        // Its branch with a commit added is #42 as it will be, checked in
        // its place.
        let (number, branch, items) = check(ProposedBranch::default());
        assert_eq!(number, NUMBER);
        let branch = branch.unwrap();
        assert_eq!(
            (branch.name.as_str(), branch.in_place_of),
            ("topic", Some(42))
        );
        assert_eq!(branch.commits, 3);
        assert!(items.iter().all(|i| i.number != 42));
        let checked = ours(&items).unwrap();
        assert_eq!(
            (checked.title.as_str(), checked.body.as_str()),
            ("Add b and c", "Fixes #7")
        );
        assert_eq!(checked.created_at, opened);
        // Apart from its commits, it is #42: its votes, labels, draft
        // state, and the issues it closes.
        assert_eq!(checked.updated_at, now);
        assert_eq!(checked.author.as_deref(), Some("author"));
        assert_eq!((checked.thumbs_up, checked.comment_count), (5, 3));
        assert_eq!(checked.labels, ["bug"]);
        let change = checked.change.unwrap();
        assert!(change.draft);
        let closes = |change: &Change| change.closes.iter().map(|c| c.number).collect::<Vec<u64>>();
        assert_eq!(closes(&change), [7, 8]);
        assert_eq!(change.commit_count, 3);

        // At #42's head, it is #42 itself, unless it is given a new title
        // or body.
        let at = |head: &str, title: Option<&str>| ProposedBranch {
            head: Some(head.to_string()),
            proposal: Proposal {
                title: title.map(String::from),
                body: None,
            },
            ..ProposedBranch::default()
        };
        let (number, branch, items) = check(at(&two, None));
        assert_eq!((number, branch.is_none(), items.len()), (42, true, 1));
        let (number, branch, items) = check(at(&two, Some("Add b, c")));
        assert_eq!((number, branch.unwrap().in_place_of), (NUMBER, Some(42)));
        let checked = ours(&items).unwrap();
        assert_eq!(
            (checked.title.as_str(), checked.body.as_str()),
            ("Add b, c", "Fixes #7")
        );
        assert_eq!(closes(checked.change.as_ref().unwrap()), [7, 8]);
        // A new body closes only the issues it links.
        let (_, _, items) = check(ProposedBranch {
            head: Some(two.clone()),
            proposal: Proposal {
                title: None,
                body: Some("Fixes #12".into()),
            },
            ..ProposedBranch::default()
        });
        let checked = ours(&items).unwrap();
        assert_eq!(closes(checked.change.as_ref().unwrap()), [12]);
        assert_eq!(checked.thumbs_up, 5);

        // Work on top of it, on a branch with another name, is new and
        // stacked on it.
        let (number, branch, items) = check(at("other", None));
        assert_eq!((number, branch.unwrap().in_place_of), (NUMBER, None));
        assert!(items.iter().any(|i| i.number == 42));
        assert_eq!(ours(&items).unwrap().created_at, now);

        // In place of #42 as if it weren't open: its head, without its
        // title or body, titled from its branch as GitHub would, and opened
        // when #42 was.
        let (number, branch, items) = check(ProposedBranch {
            instead_of: Some(42),
            ..ProposedBranch::default()
        });
        assert_eq!((number, branch.unwrap().in_place_of), (NUMBER, Some(42)));
        let checked = ours(&items).unwrap();
        assert_eq!(
            (checked.title.as_str(), checked.body.as_str()),
            ("Topic", "")
        );
        assert_eq!(checked.created_at, opened);
        // Nor what #42 gained once it was opened: votes, labels, draft
        // state, links.
        assert_eq!((checked.author.as_ref(), checked.thumbs_up), (None, 0));
        assert!(checked.labels.is_empty());
        let change = checked.change.unwrap();
        assert_eq!(change.head_sha, two);
        assert!(!change.draft && change.closes.is_empty());

        // In place of a pull request whose head is yet to be fetched.
        let mut unfetched = pr_of(47, "elsewhere");
        unfetched.change.as_mut().unwrap().head_sha = later.clone();
        let mut items = vec![unfetched];
        let instead_of = ProposedBranch {
            instead_of: Some(47),
            ..ProposedBranch::default()
        };
        propose(&work, &root, &base, &mut items, &instead_of, now).unwrap();
        assert_eq!(ours(&items).unwrap().change.unwrap().head_sha, later);

        // A branch behind its pull request, or amended since, is still
        // checked in its place; one that only shares its name isn't.
        // #46 is at a head the work clone lacks until it is fetched.
        let mut fetched = pr_of(46, "pushed");
        fetched.change.as_mut().unwrap().head_sha = pushed.clone();
        assert!(work.commit_of(&pushed).unwrap().is_none());
        let prs = [
            pr_of(43, "behind"),
            pr_of(44, "amended"),
            pr_of(45, "fresh"),
            fetched,
        ];
        let all = [43, 44, 45, 46];
        let cases = [
            ("behind", Some(43)),
            ("amended", Some(44)),
            ("fresh", None),
            ("pushed", Some(46)),
        ];
        for (head, own) in cases {
            let mut items = prs.to_vec();
            let (number, branch) =
                propose(&work, &root, &base, &mut items, &at(head, None), now).unwrap();
            let in_place_of = branch.unwrap().in_place_of;
            assert_eq!((head, number, in_place_of), (head, NUMBER, own));
            // Its own pull request is replaced; the others are kept.
            let numbers: Vec<u64> = items.iter().map(|i| i.number).collect();
            let kept: Vec<u64> = all.into_iter().filter(|n| Some(*n) != own).collect();
            assert_eq!(numbers, [kept, vec![NUMBER]].concat(), "{head}");
        }
    }

    #[test]
    fn a_body_closes_issues_as_github_links_them() {
        let closes = |body: &str| -> Vec<String> {
            closes(body, "huggingface/candle")
                .iter()
                .map(|i| format!("{}#{}", i.repo, i.number))
                .collect()
        };
        assert_eq!(
            closes(
                "Fixes #12 and closes: #13.\nResolved huggingface/candle#14, \
                 fixes https://github.com/other/repo/issues/15; fixes #12 again"
            ),
            [
                "huggingface/candle#12",
                "huggingface/candle#13",
                "huggingface/candle#14",
                "other/repo#15"
            ]
        );
        // No link without a closing keyword right before the issue.
        assert!(closes("Fixes the crash in #12. Related to #13. Prefix#14").is_empty());
    }
}
