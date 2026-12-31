//! This is a separate test binary because it changes the environment, which is
//! shared by the whole process. Requires `git-lfs`; skips itself without it.

use std::{path::Path, process::Command};

use rattler_git::{GitUrl, LazyClient, git::GIT_LFS, source::GitSource};
use reqwest_middleware::ClientWithMiddleware;
use url::Url;

fn git(repo: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "protocol.file.allow=always"])
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
}

fn init_repo(repo: &Path) {
    std::fs::create_dir(repo).unwrap();
    git(repo, &["init"]);
    git(repo, &["config", "user.email", "test@example.com"]);
    git(repo, &["config", "user.name", "Test"]);
}

#[test]
fn lfs_files_of_submodules_do_not_need_a_global_lfs_install() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("gitconfig");
    std::fs::write(&config, "").unwrap();
    // SAFETY: this is the only test in this binary and no other thread uses
    // the environment yet.
    unsafe {
        // `git lfs install` could have been run on this computer.
        std::env::set_var("GIT_CONFIG_GLOBAL", &config);
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
    }
    if GIT_LFS.is_err() {
        eprintln!("skipping test: git-lfs is not installed");
        return;
    }

    let submodule = dir.path().join("submodule");
    init_repo(&submodule);
    git(&submodule, &["lfs", "install", "--local"]);
    std::fs::write(submodule.join(".gitattributes"), "*.bin filter=lfs -text\n").unwrap();
    std::fs::write(submodule.join("data.bin"), "content").unwrap();
    git(&submodule, &["add", "."]);
    git(&submodule, &["commit", "-m", "initial"]);

    let repo = dir.path().join("repo");
    init_repo(&repo);
    let submodule_url = Url::from_directory_path(&submodule).unwrap();
    git(&repo, &["submodule", "add", submodule_url.as_str(), "sub"]);
    git(&repo, &["commit", "-m", "initial"]);

    let cache = tempfile::tempdir().unwrap();
    let client = LazyClient::new(|| -> ClientWithMiddleware { panic!("only git must be used") });
    let url = GitUrl::try_from(Url::from_directory_path(&repo).unwrap()).unwrap();
    let fetch = GitSource::new(url, client, cache.path())
        .with_lfs(Some(true))
        .fetch()
        .unwrap();

    let data = std::fs::read_to_string(fetch.path().join("sub/data.bin")).unwrap();
    assert_eq!(data, "content");
}
