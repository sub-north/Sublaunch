use super::*;
use crate::github_workbench::{git, valid_commit, valid_repository};

pub(crate) struct TestingCopy {
    project: Project,
    checkout: PathBuf,
    workspace: PathBuf,
    sources: PathBuf,
    target: PathBuf,
    executable: PathBuf,
    stamp: String,
    launch: ProjectLaunch,
}

impl App {
    pub(crate) fn github_card(&self, repository: &str) -> Option<String> {
        self.saved
            .custom
            .iter()
            .find(|project| project.repo.eq_ignore_ascii_case(repository))
            .map(|project| project.repo.clone())
    }

    pub(crate) fn existing_testing_copy(&self, public: &str) -> Option<String> {
        let repo = self
            .saved
            .testing_copies
            .get(&public.to_ascii_lowercase())?;
        self.workbench_source(repo).ok().map(|_| repo.clone())
    }

    pub(crate) fn prepare_testing_copy(&self, public: &str) -> Result<TestingCopy, String> {
        let project = self.project(public)?;
        if !valid_repository(&project.repo) || !project.is_git() {
            return Err("Choose an installed Public GitHub build.".into());
        }
        let stamp = std::fs::read_to_string(built_file(public)).unwrap_or_default();
        if !valid_commit(stamp.trim()) {
            return Err(
                "The Public build needs a recorded Git commit before it can be copied.".into(),
            );
        }
        let executable = project_exe(&project)?;
        let target = target_dir(public);
        let workspace = workspace();
        let sources = sources_root();
        let original = self.saved.project_launch.get(&project_key(public));
        let launch = ProjectLaunch {
            args: Some(
                original
                    .and_then(|value| value.args.clone())
                    .unwrap_or_else(|| self.saved.launch_args.clone()),
            ),
            switches: Some(
                original
                    .and_then(|value| value.switches.clone())
                    .unwrap_or_else(|| self.saved.extra_env.clone()),
            ),
            graphics: Some(self.saved.graphics_for(public)),
            keep_game_settings: original.is_some_and(|value| value.keep_game_settings),
            ..ProjectLaunch::default()
        };
        Ok(TestingCopy {
            project,
            checkout: self.workbench_source(public)?,
            workspace,
            sources,
            target,
            executable,
            stamp: stamp.trim().to_owned(),
            launch,
        })
    }

    pub(crate) fn register_testing_copy(
        &mut self,
        public: String,
        project: Project,
        launch: ProjectLaunch,
    ) -> String {
        let repo = project.repo.clone();
        self.saved
            .testing_copies
            .insert(public.to_ascii_lowercase(), repo.clone());
        self.saved.project_launch.insert(project_key(&repo), launch);
        self.saved.custom.push(project);
        repo
    }
}

impl TestingCopy {
    pub(crate) fn create(self) -> Result<(Project, ProjectLaunch), String> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_nanos();
        let root = self.sources.join("testing");
        std::fs::create_dir_all(&root).map_err(|error| error.to_string())?;
        let checkout = root.join(format!("{}-{now}", slug(&self.project.repo)));
        let repo = format!("{TESTING_PREFIX}{}", source_folder_id(&checkout));
        let target = self.workspace.join("target").join(slug(&repo));
        let state = self.workspace.join("data").join(slug(&repo));
        std::fs::create_dir_all(target.parent().expect("target parent"))
            .map_err(|error| error.to_string())?;
        std::fs::create_dir_all(state.parent().expect("state parent"))
            .map_err(|error| error.to_string())?;
        std::fs::create_dir(&checkout).map_err(|error| error.to_string())?;
        if let Err(error) = std::fs::create_dir(&target) {
            let _ = std::fs::remove_dir(&checkout);
            return Err(error.to_string());
        }
        if let Err(error) = std::fs::create_dir(&state) {
            let _ = std::fs::remove_dir(&checkout);
            let _ = std::fs::remove_dir(&target);
            return Err(error.to_string());
        }
        if let Err(error) = self.copy(&checkout, &target, &state) {
            let _ = std::fs::remove_dir_all(&checkout);
            let _ = std::fs::remove_dir_all(&target);
            let _ = std::fs::remove_dir_all(&state);
            return Err(error);
        }
        let mut testing = self.project;
        testing.repo = repo;
        testing.branch = None;
        testing.verified = false;
        testing.listing = Listing::default();
        Ok((testing, self.launch))
    }

    fn copy(&self, checkout: &Path, target: &Path, state: &Path) -> Result<(), String> {
        let expected = crate::build_history::fingerprint(&self.executable)
            .map_err(|error| error.to_string())?;
        let history =
            crate::build_history::read(&self.workspace.join("data").join(slug(&self.project.repo)))
                .map_err(|error| error.to_string())?;
        if let Some(record) = history
            .builds
            .iter()
            .rev()
            .find(|row| row.executable.as_ref() == Some(&expected))
        {
            if record.source != self.stamp {
                return Err(
                    "The installed executable includes changes outside the recorded Public commit."
                        .into(),
                );
            }
        } else if history
            .builds
            .iter()
            .any(|row| row.source == self.stamp && row.executable.is_some())
        {
            return Err("The installed executable differs from the recorded Public build.".into());
        }
        clone_testing_checkout(
            &self.checkout,
            checkout,
            &self.stamp,
            &self.project.clone_url(),
        )?;
        let native = || -> std::io::Result<()> {
            let relative = self
                .executable
                .strip_prefix(&self.target)
                .map_err(std::io::Error::other)?;
            let executable = target.join(relative);
            std::fs::create_dir_all(executable.parent().expect("executable parent"))?;
            copy_runtime(&self.executable, &executable)?;
            for file in [RUST_INSTALL_MARKER, "switches.txt", "build-name.txt"] {
                let original = self.target.join(file);
                if original.is_file() {
                    std::fs::copy(original, target.join(file))?;
                }
            }
            if crate::build_history::fingerprint(&executable)?.sha256 != expected.sha256
                || std::fs::read_to_string(self.target.join("built-from.txt"))?.trim() != self.stamp
            {
                return Err(std::io::Error::other(
                    "The Public build changed during the copy. Try again.",
                ));
            }
            std::fs::write(target.join("built-from.txt"), &self.stamp)?;
            build_activity::BuildActivity::record_build(target, false)?;
            crate::build_history::record_build(state, &executable, &self.stamp, None)?;
            Ok(())
        };
        native().map_err(|error| error.to_string())?;
        store_source(&self.sources, checkout)?;
        Ok(())
    }
}

fn clone_testing_checkout(
    source: &Path,
    checkout: &Path,
    commit: &str,
    public_url: &str,
) -> Result<(), String> {
    let source = source
        .to_str()
        .ok_or("The Public checkout path is invalid.")?;
    git(checkout, &["init", "--quiet"])?;
    git(
        checkout,
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            "--update-shallow",
            "--",
            source,
            commit,
        ],
    )?;
    git(
        checkout,
        &["checkout", "--quiet", "-b", "testing", "FETCH_HEAD"],
    )?;
    if checkout.join(".gitmodules").is_file() {
        git(checkout, &["remote", "add", "origin", public_url])?;
        git(checkout, &["submodule", "update", "--init", "--recursive"])?;
        git(checkout, &["remote", "remove", "origin"])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn testing_copies_the_installed_commit_and_executable_independently() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "sublaunch-copy-test-{}-{nanos}",
            std::process::id()
        ));
        let public = root.join("public");
        let sources = root.join("sources");
        let target = root.join("public-target");
        std::fs::create_dir_all(&public).unwrap();
        std::fs::create_dir_all(target.join("release")).unwrap();
        git(&public, &["init", "--quiet"]).unwrap();
        git(&public, &["config", "user.name", "Fixture"]).unwrap();
        git(
            &public,
            &["config", "user.email", "fixture@example.invalid"],
        )
        .unwrap();
        std::fs::write(public.join("feature.txt"), "installed\n").unwrap();
        git(&public, &["add", "feature.txt"]).unwrap();
        git(
            &public,
            &["-c", "commit.gpgSign=false", "commit", "-qm", "Installed"],
        )
        .unwrap();
        let stamp = git(&public, &["rev-parse", "HEAD"]).unwrap();
        std::fs::write(public.join("feature.txt"), "later\n").unwrap();
        git(
            &public,
            &[
                "-c",
                "commit.gpgSign=false",
                "commit",
                "-qam",
                "Later checkout",
            ],
        )
        .unwrap();
        let public_head = git(&public, &["rev-parse", "HEAD"]).unwrap();
        let executable = victory_program(&target.join("release"));
        std::fs::write(target.join("built-from.txt"), &stamp).unwrap();
        std::fs::write(&executable, b"installed executable").unwrap();
        let task = TestingCopy {
            project: Project {
                repo: "owner/baseline".to_owned(),
                ..test_project()
            },
            checkout: public.clone(),
            workspace: root.clone(),
            sources: sources.clone(),
            target,
            executable: executable.clone(),
            stamp: stamp.clone(),
            launch: ProjectLaunch::default(),
        };

        let (testing, _) = task.create().unwrap();
        assert!(testing.repo.starts_with(TESTING_PREFIX));
        let checkout = read_source(&sources, source_id(&testing.repo).unwrap()).unwrap();
        let copied_exe = root
            .join("target")
            .join(slug(&testing.repo))
            .join("release")
            .join(executable.file_name().unwrap());
        assert_eq!(git(&checkout, &["rev-parse", "HEAD"]).unwrap(), stamp);
        assert_eq!(git(&checkout, &["remote"]).unwrap(), "");
        assert_eq!(
            std::fs::read_to_string(checkout.join("feature.txt"))
                .unwrap()
                .trim(),
            "installed"
        );
        assert_eq!(std::fs::read(&copied_exe).unwrap(), b"installed executable");
        std::fs::write(checkout.join("feature.txt"), "testing\n").unwrap();
        std::fs::write(copied_exe, b"testing executable").unwrap();
        assert_eq!(git(&public, &["rev-parse", "HEAD"]).unwrap(), public_head);
        assert_eq!(
            std::fs::read_to_string(public.join("feature.txt"))
                .unwrap()
                .trim(),
            "later"
        );
        assert_eq!(std::fs::read(executable).unwrap(), b"installed executable");
        let shallow = root.join("shallow");
        let url = url::Url::from_directory_path(&public).unwrap();
        git(
            &root,
            &[
                "clone",
                "--quiet",
                "--depth",
                "1",
                url.as_str(),
                shallow.to_str().unwrap(),
            ],
        )
        .unwrap();
        let shallow_copy = root.join("shallow-copy");
        std::fs::create_dir(&shallow_copy).unwrap();
        clone_testing_checkout(&shallow, &shallow_copy, &public_head, url.as_str()).unwrap();
        assert_eq!(
            git(&shallow_copy, &["rev-parse", "HEAD"]).unwrap(),
            public_head
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
