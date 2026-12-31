//! This is a separate test binary because it changes the environment, which is
//! shared by the whole process.
#![cfg(unix)]

use std::{os::unix::fs::PermissionsExt, path::Path, process::Command};

use rattler_git::{GitUrl, LazyClient, git::GIT_LFS, source::GitSource};
use reqwest_middleware::ClientWithMiddleware;
use url::Url;

const POINTER: &str = "version https://git-lfs.github.com/spec/v1\n\
    oid sha256:ed7002b439e9ac845f22357d822bac1444730fbdb6016d3ec9432297b9ec9f73\n\
    size 7\n";

fn git(repo: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "protocol.file.allow=always"])
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
}

/// Creates a repository with an LFS pointer file. This does not need git-lfs.
fn init_repo(repo: &Path) {
    std::fs::create_dir(repo).unwrap();
    git(repo, &["init"]);
    git(repo, &["config", "user.email", "test@example.com"]);
    git(repo, &["config", "user.name", "Test"]);
    std::fs::write(repo.join(".gitattributes"), "*.bin filter=lfs -text\n").unwrap();
    std::fs::write(repo.join("data.bin"), POINTER).unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "initial"]);
}

/// `git lfs install` adds a required filter to the global config. It stays
/// there when git-lfs is uninstalled.
#[test]
fn checkout_works_with_the_filter_of_an_uninstalled_git_lfs() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("gitconfig");
    std::fs::write(&config, "").unwrap();
    // Hides a git-lfs that is installed on this computer.
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let git_lfs = bin.join("git-lfs");
    std::fs::write(&git_lfs, "#!/bin/sh\nexit 127\n").unwrap();
    std::fs::set_permissions(&git_lfs, PermissionsExt::from_mode(0o755)).unwrap();
    let mut path = vec![bin];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    // SAFETY: this is the only test in this binary and no other thread uses
    // the environment yet.
    unsafe {
        std::env::set_var("PATH", std::env::join_paths(path).unwrap());
        std::env::set_var("GIT_CONFIG_GLOBAL", &config);
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
    }
    assert!(GIT_LFS.is_err());

    let submodule = dir.path().join("submodule");
    init_repo(&submodule);
    let repo = dir.path().join("repo");
    init_repo(&repo);
    let submodule_url = Url::from_directory_path(&submodule).unwrap();
    git(&repo, &["submodule", "add", submodule_url.as_str(), "sub"]);
    git(&repo, &["commit", "-m", "add submodule"]);

    // The config that `git lfs install` writes.
    std::fs::write(
        &config,
        "[filter \"lfs\"]\n\
         \tclean = git-lfs clean -- %f\n\
         \tsmudge = git-lfs smudge -- %f\n\
         \tprocess = git-lfs filter-process\n\
         \trequired = true\n",
    )
    .unwrap();

    for lfs in [None, Some(true)] {
        let cache = tempfile::tempdir().unwrap();
        let client =
            LazyClient::new(|| -> ClientWithMiddleware { panic!("only git must be used") });
        let url = GitUrl::try_from(Url::from_directory_path(&repo).unwrap()).unwrap();
        let fetch = GitSource::new(url, client, cache.path())
            .with_lfs(lfs)
            .fetch()
            .unwrap();
        assert!(!fetch.lfs_ready());
        for file in ["data.bin", "sub/data.bin"] {
            let data = std::fs::read_to_string(fetch.path().join(file)).unwrap();
            assert_eq!(data, POINTER, "{file}");
        }
    }
}
