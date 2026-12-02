use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Deserialize, Serialize)]
pub struct Link {
    pub testing: String,
    pub repository: String,
    pub branch: String,
    pub account: String,
}

#[derive(Serialize)]
pub struct PublicRow {
    pub commit: String,
    pub title: String,
    pub source: Option<String>,
    pub reverted_by: Option<String>,
}

#[derive(Serialize)]
pub struct PublicFeed {
    pub head: String,
    pub rows: Vec<PublicRow>,
}

pub fn valid_repository(repo: &str) -> bool {
    repo.split_once('/').is_some_and(|(owner, name)| {
        !owner.is_empty()
            && !name.is_empty()
            && name != "."
            && name != ".."
            && owner
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    })
}

pub fn normalize_repository(input: &str) -> Option<String> {
    let input = input.trim();
    let path = input
        .strip_prefix("https://github.com/")
        .or_else(|| input.strip_prefix("github.com/"))
        .unwrap_or(input)
        .trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    valid_repository(path).then(|| path.to_owned())
}

pub fn valid_commit(commit: &str) -> bool {
    commit.len() == 40 && commit.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut command = crate::tools::git();
    crate::hide_window(&mut command);
    let output = command
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "Never")
        .args(["-c", "credential.useHttpPath=true"])
        .args(args)
        .output()
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().into())
    } else {
        let problem = String::from_utf8_lossy(&output.stderr);
        Err(if problem.trim().is_empty() {
            format!("Git exited with {}.", output.status)
        } else {
            problem.trim().into()
        })
    }
}

pub fn preview(checkout: &Path, commit: &str) -> Result<String, String> {
    if !valid_commit(commit) {
        return Err("Choose a clean, recorded Git commit.".into());
    }
    git(
        checkout,
        &["show", "--no-ext-diff", "--stat", "--format=fuller", commit],
    )
}

fn credential(repo: &str, connect: bool) -> Result<String, String> {
    if !valid_repository(repo) {
        return Err("Choose a GitHub repository in owner/name format.".into());
    }
    let mut command = crate::tools::git();
    crate::hide_window(&mut command);
    let mut child = command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", if connect { "Auto" } else { "Never" })
        .args(["-c", "credential.useHttpPath=true", "credential", "fill"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| error.to_string())?;
    child
        .stdin
        .take()
        .ok_or("Git credential input is unavailable.")?
        .write_all(format!("protocol=https\nhost=github.com\npath={repo}.git\n\n").as_bytes())
        .map_err(|error| error.to_string())?;
    let output = child
        .wait_with_output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err("GitHub credentials are unavailable. Sign in with your Git credential helper and try again.".into());
    }
    let credential = String::from_utf8_lossy(&output.stdout);
    credential
        .lines()
        .find_map(|line| line.strip_prefix("password="))
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "Git did not provide a GitHub credential.".into())
}

fn api<T: serde::de::DeserializeOwned>(url: &str, token: &str) -> Result<T, String> {
    let response = ureq::AgentBuilder::new()
        .redirects(0)
        .build()
        .get(url)
        .timeout(Duration::from_secs(15))
        .set("Accept", "application/vnd.github+json")
        .set("User-Agent", "Sublaunch")
        .set("Authorization", &format!("Bearer {token}"))
        .call()
        .map_err(|error| match error {
            ureq::Error::Status(code, _) => format!("GitHub returned HTTP {code}."),
            ureq::Error::Transport(_) => "GitHub could not be reached.".into(),
        })?;
    response
        .into_json()
        .map_err(|_| "GitHub returned unreadable build history.".into())
}

pub fn connect(testing: String, repository: String, branch: String) -> Result<Link, String> {
    #[derive(Deserialize)]
    struct Account {
        login: String,
    }
    let token = credential(&repository, true)?;
    let account: Account = api("https://api.github.com/user", &token)?;
    let link = Link {
        testing,
        repository,
        branch,
        account: account.login,
    };
    feed_with_token(&link, &token)?;
    Ok(link)
}

pub fn feed(link: &Link) -> Result<PublicFeed, String> {
    feed_with_token(link, &credential(&link.repository, false)?)
}

fn feed_with_token(link: &Link, token: &str) -> Result<PublicFeed, String> {
    #[derive(Deserialize)]
    struct GitHubCommit {
        sha: String,
        commit: GitHubDetails,
    }
    #[derive(Deserialize)]
    struct GitHubDetails {
        message: String,
    }
    #[derive(Deserialize)]
    struct GitRef {
        object: GitObject,
    }
    #[derive(Deserialize)]
    struct GitObject {
        sha: String,
    }
    if !valid_repository(&link.repository) || !crate::launcher::valid_branch(&link.branch) {
        return Err("The GitHub repository or branch is invalid.".into());
    }
    let mut reference = url::Url::parse(&format!(
        "https://api.github.com/repos/{}/git/ref/heads",
        link.repository
    ))
    .map_err(|_| "The GitHub repository is invalid.")?;
    reference
        .path_segments_mut()
        .map_err(|_| "The GitHub branch is invalid.")?
        .extend(link.branch.split('/'));
    let head = api::<GitRef>(reference.as_str(), token)?.object.sha;
    if !valid_commit(&head) {
        return Err("GitHub returned an invalid public branch head.".into());
    }
    let address = url::Url::parse(&format!(
        "https://api.github.com/repos/{}/commits",
        link.repository
    ))
    .map_err(|_| "The GitHub repository is invalid.")?;
    let mut commits = Vec::new();
    for page in 1.. {
        let mut page_url = address.clone();
        page_url
            .query_pairs_mut()
            .append_pair("sha", &head)
            .append_pair("per_page", "100")
            .append_pair("page", &page.to_string());
        let entries: Vec<GitHubCommit> = api(page_url.as_str(), token)?;
        let last = entries.len() < 100;
        commits.extend(
            entries
                .into_iter()
                .filter(|entry| valid_commit(&entry.sha))
                .map(|entry| (entry.sha, entry.commit.message)),
        );
        if last {
            break;
        }
    }
    Ok(PublicFeed {
        head,
        rows: public_rows(commits),
    })
}

fn trailer<'a>(body: &'a str, name: &str) -> Option<&'a str> {
    body.lines()
        .rev()
        .take_while(|line| !line.trim().is_empty())
        .find_map(|line| line.strip_prefix(name))
        .map(str::trim)
        .filter(|value| valid_commit(value))
}

fn public_rows(commits: Vec<(String, String)>) -> Vec<PublicRow> {
    let reversals: std::collections::BTreeMap<_, _> = commits
        .iter()
        .filter_map(|(id, body)| Some((trailer(body, "Sublaunch-Reverts:")?, id)))
        .collect();
    commits
        .iter()
        .filter(|(_, body)| trailer(body, "Sublaunch-Reverts:").is_none())
        .map(|(id, body)| PublicRow {
            commit: id.clone(),
            title: body.lines().next().unwrap_or(id).into(),
            source: trailer(body, "Sublaunch-Source:").map(str::to_owned),
            reverted_by: reversals.get(id.as_str()).map(|id| (*id).clone()),
        })
        .collect()
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self, String> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("sublaunch-publish-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&path).map_err(|error| error.to_string())?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn publish(link: &Link, testing: &Path, source: &str) -> Result<String, String> {
    if !valid_commit(source) {
        return Err("This build needs a clean, recorded commit before it can be published.".into());
    }
    let feed = feed(link)?;
    if let Some(existing) = feed
        .rows
        .iter()
        .find(|row| row.source.as_deref() == Some(source) && row.reverted_by.is_none())
    {
        return Ok(existing.commit.clone());
    }
    change_public(link, &feed.head, |dir| take_commit(dir, testing, source))
}

pub fn revert(link: &Link, commit: &str, expected_head: &str) -> Result<String, String> {
    if !valid_commit(commit) {
        return Err("The published commit is invalid.".into());
    }
    let current = feed(link)?;
    let entry = current
        .rows
        .iter()
        .find(|row| row.commit == commit && row.source.is_some())
        .ok_or("Choose a change published from Testing.")?;
    if let Some(reversal) = &entry.reverted_by {
        return Ok(reversal.clone());
    }
    if current.head != expected_head {
        return Err("The public branch has changed. Refresh Public and review the later changes before removing this addition.".into());
    }
    change_public(link, expected_head, |dir| {
        reverse_commit(dir, commit, &entry.title)
    })
}

fn take_commit(dir: &Path, testing: &Path, source: &str) -> Result<String, String> {
    let title = git(testing, &["show", "-s", "--format=%s", source])?;
    let checkout = testing
        .to_str()
        .ok_or("The Testing checkout path is invalid.")?;
    git(dir, &["fetch", "--no-tags", "--", checkout, source])?;
    let body = git(dir, &["cat-file", "-p", source])?;
    let parents: Vec<_> = body
        .lines()
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.strip_prefix("parent "))
        .collect();
    match parents.as_slice() {
        [] => {
            git(dir, &["cherry-pick", "--no-commit", source])?;
        }
        [parent] => {
            if git(dir, &["cat-file", "-e", parent]).is_err() {
                let remote = git(testing, &["remote", "get-url", "origin"])?;
                let url = url::Url::parse(&remote).ok().filter(|url| {
                    url.scheme() == "https" && url.host_str() == Some("github.com") && url.username().is_empty()
                        && url.password().is_none() && url.query().is_none() && url.fragment().is_none()
                }).ok_or("The Testing commit’s parent is missing. Fetch the Testing history before publishing.")?;
                git(dir, &["fetch", "--no-tags", "--", url.as_str(), parent])?;
            }
            git(
                dir,
                &[
                    "diff",
                    "--no-ext-diff",
                    "--binary",
                    "--full-index",
                    "--output=.git/sublaunch-change.patch",
                    parent,
                    source,
                    "--",
                ],
            )?;
            git(
                dir,
                &["apply", "--3way", "--index", ".git/sublaunch-change.patch"],
            )?;
        }
        _ => {
            return Err(
                "Choose an individual change. Publishing a merge commit is ambiguous.".into(),
            )
        }
    }
    Ok(format!("{title}\n\nSublaunch-Source: {source}"))
}

fn reverse_commit(dir: &Path, commit: &str, title: &str) -> Result<String, String> {
    git(dir, &["merge-base", "--is-ancestor", commit, "HEAD"])?;
    git(dir, &["revert", "--no-commit", commit])?;
    Ok(format!("Revert {title}\n\nSublaunch-Reverts: {commit}"))
}

fn change_public(
    link: &Link,
    expected_head: &str,
    operation: impl FnOnce(&Path) -> Result<String, String>,
) -> Result<String, String> {
    if !valid_repository(&link.repository) {
        return Err("The linked GitHub repository is invalid.".into());
    }
    let destination = format!("https://github.com/{}.git", link.repository);
    change_remote(&destination, link, expected_head, operation)
}

fn change_remote(
    destination: &str,
    link: &Link,
    expected_head: &str,
    operation: impl FnOnce(&Path) -> Result<String, String>,
) -> Result<String, String> {
    let workspace = Scratch::new()?;
    let target = format!("HEAD:refs/heads/{}", link.branch);
    git(
        &workspace.0,
        &[
            "clone",
            "--no-tags",
            "--single-branch",
            "--branch",
            &link.branch,
            "--",
            destination,
            ".",
        ],
    )?;
    if git(&workspace.0, &["rev-parse", "HEAD"])? != expected_head
        || git(&workspace.0, &["symbolic-ref", "--short", "HEAD"])? != link.branch
    {
        return Err("The linked public branch changed. Refresh it and try again.".into());
    }
    git(
        &workspace.0,
        &["config", "core.hooksPath", "disabled-sublaunch-hooks"],
    )?;
    let message = operation(&workspace.0)?;
    let email = format!("{}@users.noreply.github.com", link.account);
    git(
        &workspace.0,
        &[
            "-c",
            &format!("user.name={}", link.account),
            "-c",
            &format!("user.email={email}"),
            "commit",
            "-m",
            &message,
        ],
    )?;
    let commit = git(&workspace.0, &["rev-parse", "HEAD"])?;
    git(
        &workspace.0,
        &["merge-base", "--is-ancestor", expected_head, &commit],
    )?;
    let lease = format!(
        "--force-with-lease=refs/heads/{}:{expected_head}",
        link.branch
    );
    git(
        &workspace.0,
        &["push", "--porcelain", &lease, "origin", &target],
    )?;
    Ok(commit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_github_links_and_repository_names() {
        for input in [
            "owner/project",
            "github.com/owner/project",
            "https://github.com/owner/project.git/",
        ] {
            assert_eq!(
                normalize_repository(input).as_deref(),
                Some("owner/project")
            );
        }
        for input in [
            "https://example.com/owner/project",
            "github.com/owner/project/tree/main",
            "owner/../project",
        ] {
            assert!(normalize_repository(input).is_none());
        }
    }

    #[test]
    fn the_public_feed_marks_only_the_selected_published_addition_removed() {
        let first = "a".repeat(40);
        let second = "b".repeat(40);
        let reversal = "c".repeat(40);
        let source = "d".repeat(40);
        let rows = public_rows(vec![
            (
                reversal.clone(),
                format!("Undo first\n\nSublaunch-Reverts: {first}"),
            ),
            (
                second,
                format!("Second feature\n\nSublaunch-Source: {source}"),
            ),
            (
                first,
                format!("First feature\n\nSublaunch-Source: {source}"),
            ),
        ]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].title, "Second feature");
        assert_eq!(rows[0].reverted_by, None);
        assert_eq!(rows[1].reverted_by, Some(reversal));
    }

    #[test]
    fn publishes_one_change_and_reverses_it_without_touching_testing() {
        let fixture = Scratch::new().unwrap();
        let testing = fixture.0.join("testing");
        let public = fixture.0.join("public");
        std::fs::create_dir(&testing).unwrap();
        std::fs::create_dir(&public).unwrap();
        git(&testing, &["init", "-b", "main"]).unwrap();
        git(&testing, &["config", "user.name", "Fixture"]).unwrap();
        git(
            &testing,
            &["config", "user.email", "fixture@example.invalid"],
        )
        .unwrap();
        git(&testing, &["commit", "--allow-empty", "-m", "Baseline"]).unwrap();
        git(&public, &["init", "--bare"]).unwrap();
        let remote = public.to_str().unwrap();
        git(&testing, &["push", remote, "HEAD:refs/heads/main"]).unwrap();
        let add = |file: &str, title: &str| {
            std::fs::write(testing.join(file), title).unwrap();
            git(&testing, &["add", "--", file]).unwrap();
            git(&testing, &["commit", "-m", title]).unwrap();
            git(&testing, &["rev-parse", "HEAD"]).unwrap()
        };
        let first = add("first.txt", "First addition");
        let second = add("second.txt", "Second addition");
        let link = Link {
            testing: "testing".into(),
            repository: "fixture/public".into(),
            branch: "main".into(),
            account: "fixture".into(),
        };
        let baseline = git(&public, &["rev-parse", "refs/heads/main"]).unwrap();
        let published_first = change_remote(remote, &link, &baseline, |dir| {
            take_commit(dir, &testing, &first)
        })
        .unwrap();
        assert!(change_remote(remote, &link, &baseline, |dir| take_commit(
            dir, &testing, &second
        ))
        .is_err());
        let published_second = change_remote(remote, &link, &published_first, |dir| {
            take_commit(dir, &testing, &second)
        })
        .unwrap();
        let reversed = change_remote(remote, &link, &published_second, |dir| {
            reverse_commit(dir, &published_first, "First addition")
        })
        .unwrap();
        assert_ne!(reversed, published_second);
        assert_eq!(
            git(&public, &["ls-tree", "--name-only", "refs/heads/main"]).unwrap(),
            "second.txt"
        );
        assert_eq!(git(&testing, &["rev-parse", "HEAD"]).unwrap(), second);
        assert!(git(&testing, &["status", "--porcelain"])
            .unwrap()
            .is_empty());
        assert!(testing.join("first.txt").is_file());
    }
}
