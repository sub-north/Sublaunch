use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const HISTORY: &str = "build-history.json";
static WRITE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Default, Deserialize, Serialize)]
pub struct BuildHistory {
    pub builds: Vec<BuildRecord>,
    pub unmatched_runs: Vec<PlayRecord>,
}

#[derive(Deserialize, Serialize)]
pub struct BuildRecord {
    pub id: u64,
    pub built_at: u64,
    pub source: String,
    pub summary: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub failure: Option<String>,
    #[serde(default)]
    pub publication: Option<Publication>,
    pub executable: Option<Executable>,
    pub runs: Vec<PlayRecord>,
}

#[derive(Deserialize, Serialize)]
pub struct Publication {
    pub repository: String,
    pub branch: String,
    pub commit: String,
    pub reverted_by: Option<String>,
}

#[derive(Deserialize, Serialize, PartialEq)]
pub struct Executable {
    pub path: PathBuf,
    pub sha256: String,
}

#[derive(Deserialize, Serialize)]
pub struct RunIdentity {
    pub build_id: Option<u64>,
    pub expected_build_id: Option<u64>,
    pub executable: Executable,
    pub started_at: u64,
    pub settings: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    Closed,
    Stopped,
    Restarted,
    Failed,
}

#[derive(Deserialize, Serialize)]
pub struct PlayRecord {
    pub identity: RunIdentity,
    pub outcome: RunOutcome,
    pub elapsed_ms: u64,
    pub average_fps: Option<f64>,
    #[serde(default)]
    pub average_frame_ms: Option<f64>,
}

pub fn read(state: &Path) -> io::Result<BuildHistory> {
    match fs::read(state.join(HISTORY)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BuildHistory::default()),
        Err(error) => Err(error),
    }
}

fn update<T>(state: &Path, change: impl FnOnce(&mut BuildHistory) -> T) -> io::Result<T> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let mut history = read(state)?;
    let result = change(&mut history);
    fs::create_dir_all(state)?;
    let temporary = state.join(format!("build-history-{}.tmp", std::process::id()));
    fs::write(
        &temporary,
        serde_json::to_vec(&history).map_err(io::Error::other)?,
    )?;
    fs::rename(temporary, state.join(HISTORY))?;
    Ok(result)
}

pub fn fingerprint(executable: &Path) -> io::Result<Executable> {
    let path = executable.canonicalize()?;
    let mut file = File::open(&path)?;
    let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = [0; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    let sha256 = digest
        .finish()
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(Executable { path, sha256 })
}

/// Resolve the binary currently installed, including restores of an older build.
pub fn installed_id(state: &Path, program: &Path, source: Option<&str>) -> Option<u64> {
    let history = read(state).ok()?;
    if history.builds.is_empty() {
        return None;
    }
    let executable = fingerprint(program).ok()?;
    let mut matches = history.builds.iter().rev()
        .filter(|build| build.executable.as_ref() == Some(&executable));
    let newest = matches.next()?;
    if source.is_none() || Some(newest.source.as_str()) == source {
        return Some(newest.id);
    }
    Some(matches.find(|build| Some(build.source.as_str()) == source).unwrap_or(newest).id)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn record_build(
    state: &Path,
    executable: &Path,
    source: &str,
    summary: Option<String>,
) -> io::Result<u64> {
    let executable = fingerprint(executable)?;
    update(state, |history| {
        let id = history.builds.last().map_or(1, |last| last.id + 1);
        history.builds.push(BuildRecord {
            id,
            built_at: now_ms(),
            source: source.to_owned(),
            summary,
            note: None,
            failure: None,
            publication: None,
            executable: Some(executable),
            runs: Vec::new(),
        });
        id
    })
}

pub fn record_failure(state: &Path, source: &str, failure: &str) -> io::Result<()> {
    update(state, |history| {
        let id = history.builds.last().map_or(1, |last| last.id + 1);
        history.builds.push(BuildRecord {
            id,
            built_at: now_ms(),
            source: source.into(),
            summary: None,
            note: None,
            failure: Some(failure.into()),
            publication: None,
            executable: None,
            runs: Vec::new(),
        });
    })
}

pub fn record_publication(state: &Path, id: u64, publication: Publication) -> io::Result<()> {
    update(state, |history| {
        if let Some(entry) = history.builds.iter_mut().find(|entry| entry.id == id) {
            entry.publication = Some(publication);
        }
    })
}

pub fn record_reversal(
    state: &Path,
    repository: &str,
    branch: &str,
    commit: &str,
    reversal: &str,
) -> io::Result<()> {
    update(state, |history| {
        for publication in history
            .builds
            .iter_mut()
            .filter_map(|entry| entry.publication.as_mut())
        {
            if publication.repository == repository
                && publication.branch == branch
                && publication.commit == commit
            {
                publication.reverted_by = Some(reversal.into());
            }
        }
    })
}

pub fn set_note(state: &Path, id: u64, value: &str) -> io::Result<()> {
    let value = value.trim();
    if value.chars().count() > 280 || value.contains(['\r', '\n']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Use one line of up to 280 characters.",
        ));
    }
    update(state, |history| {
        let record = history
            .builds
            .iter_mut()
            .find(|entry| entry.id == id)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "The build no longer exists.")
            })?;
        record.note = (!value.is_empty()).then(|| value.into());
        Ok(())
    })?
}

pub fn begin_run(
    state: &Path,
    executable: &Path,
    expected_source: Option<&str>,
) -> io::Result<RunIdentity> {
    let executable = fingerprint(executable)?;
    let history = read(state)?;
    let expected = history.builds.iter().rev().find(|entry| {
        entry.executable.is_some()
            && expected_source.is_none_or(|stamp| entry.source == stamp.trim())
    });
    let build_id = expected
        .filter(|entry| entry.executable.as_ref() == Some(&executable))
        .map(|entry| entry.id);
    Ok(RunIdentity {
        build_id,
        expected_build_id: expected.map(|entry| entry.id),
        executable,
        started_at: now_ms(),
        settings: None,
    })
}

pub fn finish_run(
    state: &Path,
    identity: RunIdentity,
    outcome: RunOutcome,
    average_fps: Option<f64>,
    average_frame_ms: Option<f64>,
) -> io::Result<()> {
    let elapsed_ms = now_ms().saturating_sub(identity.started_at);
    let run = PlayRecord {
        identity,
        outcome,
        elapsed_ms,
        average_fps,
        average_frame_ms,
    };
    update(state, |history| {
        if let Some(build) = history
            .builds
            .iter_mut()
            .find(|entry| Some(entry.id) == run.identity.build_id)
        {
            build.runs.push(run);
        } else {
            history.unmatched_runs.push(run);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_the_built_binary_and_keeps_mismatches_out_of_its_playtests() {
        let root =
            std::env::temp_dir().join(format!("sublaunch-build-history-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let executable = root.join("test-build.exe");
        std::fs::write(&executable, b"built binary").unwrap();
        let id = record_build(&root, &executable, "first", None).unwrap();
        record_failure(&root, "failed", "compile stopped").unwrap();
        let attempt = begin_run(&root, &executable, Some("first")).unwrap();
        assert_eq!(attempt.build_id, Some(id));
        finish_run(&root, attempt, RunOutcome::Closed, Some(28.0), Some(35.0)).unwrap();

        std::fs::write(&executable, b"stale binary").unwrap();
        let attempt = begin_run(&root, &executable, Some("first")).unwrap();
        assert_eq!(attempt.build_id, None);
        assert_eq!(attempt.expected_build_id, Some(id));
        finish_run(&root, attempt, RunOutcome::Failed, None, None).unwrap();

        let history = read(&root).unwrap();
        assert_eq!(history.builds.len(), 2);
        assert!(history.builds[1].executable.is_none());
        assert_eq!(history.builds[0].runs.len(), 1);
        assert_eq!(history.builds[0].runs[0].average_fps, Some(28.0));
        assert_eq!(history.builds[0].runs[0].average_frame_ms, Some(35.0));
        assert_eq!(history.unmatched_runs.len(), 1);
        assert_eq!(history.unmatched_runs[0].outcome, RunOutcome::Failed);
        assert_eq!(installed_id(&root, &executable, Some("first")), None);
        let other = record_build(&root, &executable, "second", None).unwrap();
        assert_eq!(installed_id(&root, &executable, Some("second")), Some(other));
        std::fs::write(&executable, b"built binary").unwrap();
        assert_eq!(installed_id(&root, &executable, None), Some(id));
        let rebuilt = record_build(&root, &executable, "third", None).unwrap();
        assert_eq!(installed_id(&root, &executable, Some("first")), Some(id));
        assert_eq!(installed_id(&root, &executable, None), Some(rebuilt));
        std::fs::remove_dir_all(root).unwrap();
    }
}
