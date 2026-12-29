//! This is a separate test binary because it changes the environment, which is
//! shared by the whole process.

use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::Command,
};

use rattler_git::{
    GitError, GitUrl, credentials::store_credentials_from_url, git::GitReference, source::GitSource,
};
use rattler_networking::LazyClient;
use reqwest_middleware::ClientWithMiddleware;
use url::Url;

fn git(repo: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
}

/// Creates the bare repository `<root>/<name>.git` with a file called `name`
/// and optionally a submodule in `sub`. Returns its commit.
fn create_repo(root: &Path, name: &str, submodule: Option<(&str, &str)>) -> String {
    let work = tempfile::tempdir().unwrap();
    let work = work.path();
    git(work, &["init", "--initial-branch=main"]);
    git(work, &["config", "user.email", "test@example.com"]);
    git(work, &["config", "user.name", "Test"]);
    std::fs::write(work.join(name), name).unwrap();
    if let Some((url, commit)) = submodule {
        let gitmodules = format!("[submodule \"sub\"]\n\tpath = sub\n\turl = {url}\n");
        std::fs::write(work.join(".gitmodules"), gitmodules).unwrap();
        let entry = format!("160000,{commit},sub");
        git(work, &["update-index", "--add", "--cacheinfo", &entry]);
    }
    git(work, &["add", name]);
    if submodule.is_some() {
        git(work, &["add", ".gitmodules"]);
    }
    git(work, &["commit", "-m", "initial"]);

    let bare = root.join(format!("{name}.git"));
    git(work, &["clone", "--bare", ".", bare.to_str().unwrap()]);
    // Lets git fetch the repository from a server that only serves files.
    git(&bare, &["update-server-info"]);
    let commit = std::fs::read_to_string(work.join(".git/refs/heads/main")).unwrap();
    commit.trim().to_string()
}

/// Serves the files in `root` to requests from `user` with password `hunter2`.
fn serve(root: PathBuf) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let root = root.clone();
            std::thread::spawn(move || respond(stream.unwrap(), &root));
        }
    });
    port
}

fn respond(mut stream: TcpStream, root: &Path) {
    let mut lines = BufReader::new(stream.try_clone().unwrap())
        .lines()
        .map_while(Result::ok);
    let Some(request) = lines.next() else { return };
    // `user:hunter2` in base64.
    let authorized = lines
        .take_while(|line| !line.is_empty())
        .filter(|line| line.ends_with("Basic dXNlcjpodW50ZXIy"))
        .count()
        == 1;
    let path = request.split([' ', '?']).nth(1).unwrap();
    let (status, body) = if !authorized {
        ("401 Unauthorized", Vec::new())
    } else if let Ok(body) = std::fs::read(root.join(&path[1..])) {
        ("200 OK", body)
    } else {
        ("404 Not Found", Vec::new())
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nWWW-Authenticate: Basic realm=\"test\"\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(&body);
}

/// All files in `dir` that contain the password.
fn files_with_password(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files_with_password(&path));
        } else if std::fs::read(&path)
            .unwrap()
            .windows(7)
            .any(|bytes| bytes == b"hunter2")
        {
            found.push(path);
        }
    }
    found
}

fn fetch(url: Url, cache: &Path) -> Result<PathBuf, GitError> {
    let client = LazyClient::new(|| -> ClientWithMiddleware { panic!("only git must be used") });
    let url = GitUrl::from_reference(url, GitReference::Branch("main".to_string()));
    let fetch = GitSource::new(url, client, cache).fetch()?;
    Ok(fetch.path().to_path_buf())
}

#[test]
fn submodules_use_credentials_without_storing_them() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("gitconfig");
    std::fs::write(&config, "").unwrap();
    // SAFETY: this is the only test in this binary and no other thread uses
    // the environment yet.
    unsafe {
        // The credential helper of the developer must not be used.
        std::env::set_var("GIT_CONFIG_GLOBAL", &config);
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        std::env::set_var("GIT_TERMINAL_PROMPT", "0");
    }

    let root = dir.path().join("repos");
    std::fs::create_dir(&root).unwrap();
    let nested = create_repo(&root, "nested", None);
    let sibling = create_repo(&root, "sibling", Some(("../nested.git", &nested)));
    for name in ["inline", "stored"] {
        create_repo(&root, name, Some(("../sibling.git", &sibling)));
    }
    create_repo(&root, "broken", Some(("../missing.git", &sibling)));

    let port = serve(root);
    let with_password = |name: &str| {
        Url::parse(&format!("http://user:hunter2@127.0.0.1:{port}/{name}.git")).unwrap()
    };
    // These credentials are only known from the store.
    store_credentials_from_url(&with_password("stored"));
    let stored = Url::parse(&format!("http://127.0.0.1:{port}/stored.git")).unwrap();

    for url in [with_password("inline"), stored] {
        let cache = tempfile::tempdir().unwrap();
        let checkout = fetch(url, cache.path()).unwrap();
        assert!(checkout.join("sub/sibling").is_file());
        assert!(checkout.join("sub/sub/nested").is_file());
        assert_eq!(files_with_password(cache.path()), Vec::<PathBuf>::new());
    }

    let cache = tempfile::tempdir().unwrap();
    let error = fetch(with_password("broken"), cache.path()).unwrap_err();
    let error = format!("{error} {error:?}");
    assert!(error.contains("missing.git"), "{error}");
    assert!(!error.contains("hunter2"), "{error}");
}
