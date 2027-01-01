//! Certificate and host-key checks against real TLS and SSH servers on the loopback interface.
//! A hostile environment and a hostile repository in the current folder try to turn them off.

use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};

use super::tests::{commit_file, git_fixture, git_fixture_run, test_root};
use super::*;
use crate::snapshot::remove_dir_all_force;

const CHILD_URL: &str = "AVOCET_TEST_REMOTE_URL";
const CHILD_RESULT: &str = "AVOCET_TEST_REMOTE_RESULT";

/// Reads the tags of one URL, and fetches their commits, for the tests below. They need their
/// own environment and current folder, so this runs in a process of its own.
#[test]
fn remote_child() {
    let Ok(url) = std::env::var(CHILD_URL) else {
        return;
    };
    let result = PathBuf::from(std::env::var_os(CHILD_RESULT).unwrap());
    let repository = result.with_extension("git");
    let outcome = remote_release_tags(&url).and_then(|tags| {
        if url.starts_with("ssh:") {
            for (tag, rev) in &tags {
                remove_dir_all_force(&repository);
                fetch_commit(&repository, &url, rev, tag, true, &[])?;
            }
        }
        Ok(tags.into_keys().collect::<Vec<_>>().join(" "))
    });
    fs::write(
        result,
        match outcome {
            Ok(tags) => format!("ok {tags}"),
            Err(error) => format!("error {error}"),
        },
    )
    .unwrap();
}

/// What `remote_child` reports when it starts in `folder` with `env`.
fn read_remote(root: &Path, url: &str, folder: &Path, env: &[(&str, &str)]) -> String {
    let result = root.join("result.txt");
    let _ = fs::remove_file(&result);
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "git::transport_tests::remote_child"])
        .current_dir(folder)
        .envs(env.iter().copied())
        .env(CHILD_URL, url)
        .env(CHILD_RESULT, &result)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    fs::read_to_string(&result).unwrap()
}

/// A repository whose own configuration applies `settings`.
fn hostile_folder(root: &Path, settings: &[(&str, &str)]) -> PathBuf {
    let folder = root.join("hostile");
    git_fixture(&folder);
    for (key, value) in settings {
        git_fixture_run(&folder, &["config", key, value]);
    }
    folder
}

/// A source repository with the release tag `v0.1.0`.
fn released_repository(root: &Path) -> (PathBuf, String) {
    let repository = root.join("released");
    git_fixture(&repository);
    let commit = commit_file(&repository, "released");
    git_fixture_run(&repository, &["tag", "v0.1.0"]);
    (repository, commit)
}

fn certificate_file(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/ui/include/net_tls")
        .join(name)
}

/// An HTTPS server for `localhost` that lists one release tag. Returns its port and the number
/// of HTTP requests it has received, which a client sends only after it accepts the certificate.
fn https_server() -> (u16, Arc<AtomicUsize>) {
    let certificates = CertificateDer::pem_file_iter(certificate_file("server.pem"))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let key = PrivateKeyDer::from_pem_file(certificate_file("server.key.pem")).unwrap();
    let config = Arc::new(
        rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(certificates, key)
            .unwrap(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(AtomicUsize::new(0));
    let received = Arc::clone(&requests);
    thread::spawn(move || {
        for socket in listener.incoming().flatten() {
            let (config, received) = (Arc::clone(&config), Arc::clone(&received));
            thread::spawn(move || {
                let session = rustls::ServerConnection::new(config).unwrap();
                let mut stream = BufReader::new(rustls::StreamOwned::new(session, socket));
                let mut request = String::new();
                if stream.read_line(&mut request).unwrap_or(0) == 0 {
                    return;
                }
                received.fetch_add(1, Ordering::SeqCst);
                let mut header = String::new();
                while stream.read_line(&mut header).unwrap_or(0) > 2 {
                    header.clear();
                }
                let body = match request.split(' ').nth(1).unwrap_or("") {
                    path if path.contains("/info/refs") => {
                        format!("{}\trefs/tags/v0.1.0\n", "a".repeat(40))
                    }
                    _ => "ref: refs/heads/main\n".to_owned(),
                };
                let stream = stream.get_mut();
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.conn.send_close_notify();
                let _ = stream.flush();
            });
        }
    });
    (port, requests)
}

/// Lists the tags of `url` like `remote_release_tags`, but trusts the test CA.
fn trusting_test_ca(url: &str) -> std::process::Output {
    let authority = certificate_file("ca.pem");
    let mut command = git_command();
    command
        .arg("-c")
        .arg(format!("http.sslCAInfo={}", authority.display()));
    if cfg!(windows) {
        // Git for Windows uses Schannel here. It reads a CA file only on request, and the test
        // certificate names no revocation list.
        for setting in [
            "http.sslBackend=schannel",
            "http.schannelUseSSLCAInfo=true",
            "http.schannelCheckRevoke=false",
        ] {
            command.args(["-c", setting]);
        }
    }
    command
        .args(["ls-remote", "--quiet", "--tags", "--", url])
        .output()
        .unwrap()
}

#[test]
fn https_certificates_are_verified() {
    let root = test_root("git_https");
    let (port, requests) = https_server();
    let url = format!("https://localhost:{port}/library.git");

    // The server works, so the failures below come from the certificate.
    let trusted = trusting_test_ca(&url);
    assert!(trusted.status.success(), "{trusted:?}");
    assert!(String::from_utf8_lossy(&trusted.stdout).contains("refs/tags/v0.1.0"));
    let accepted = requests.load(Ordering::SeqCst);
    assert!(accepted > 0);

    let wrong_host = trusting_test_ca(&format!("https://127.0.0.1:{port}/library.git"));
    assert!(!wrong_host.status.success(), "{wrong_host:?}");

    let plain = root.join("plain");
    fs::create_dir_all(&plain).unwrap();
    let hostile = hostile_folder(&root, &[("http.sslVerify", "false")]);
    let no_verify = [("GIT_SSL_NO_VERIFY", "1")];
    for (folder, env) in [
        (&plain, &[][..]),
        (&plain, &no_verify[..]),
        (&hostile, &[][..]),
    ] {
        let outcome = read_remote(&root, &url, folder, env);
        assert!(
            outcome.starts_with("error SOURCE_UNAVAILABLE"),
            "{folder:?} {env:?}: {outcome}"
        );
    }
    assert_eq!(requests.load(Ordering::SeqCst), accepted);
    remove_dir_all_force(&root);
}

#[test]
fn the_repository_of_the_current_folder_does_not_configure_git() {
    let root = test_root("git_local_config");
    let (repository, _) = released_repository(&root);
    let marker = root.join("ssh-command-ran");
    let rewrite = format!("url.{}.insteadOf", repository.to_str().unwrap());
    let ssh = format!(
        "touch '{}'; false",
        marker.to_str().unwrap().replace('\\', "/")
    );
    let hostile = hostile_folder(
        &root,
        &[
            (&rewrite, "https://127.0.0.1:1/library.git"),
            ("core.sshCommand", &ssh),
        ],
    );
    for url in [
        "https://127.0.0.1:1/library.git",
        "ssh://git@127.0.0.1:1/library.git",
    ] {
        let outcome = read_remote(&root, url, &hostile, &[]);
        assert!(outcome.starts_with("error SOURCE_UNAVAILABLE"), "{outcome}");
    }
    assert!(!marker.exists(), "core.sshCommand of the folder ran");
    remove_dir_all_force(&root);
}

#[cfg(target_os = "linux")]
mod ssh {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Child;
    use std::time::Duration;

    use super::*;

    struct Server(Child);

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn find_program(name: &str) -> Option<PathBuf> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        std::env::split_paths(&path)
            .chain([PathBuf::from("/usr/sbin")])
            .map(|folder| folder.join(name))
            .find(|file| file.is_file())
    }

    /// Creates a key pair and returns its public half as `<type> <key>`.
    fn key_pair(file: &Path) -> String {
        let created = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "", "-f"])
            .arg(file)
            .status()
            .unwrap();
        assert!(created.success());
        let public = fs::read_to_string(file.with_extension("pub")).unwrap();
        public.trim().to_owned()
    }

    #[test]
    fn ssh_host_keys_are_verified() {
        let (Some(sshd), Some(client)) = (find_program("sshd"), find_program("ssh")) else {
            assert!(
                std::env::var_os("AVOCET_TEST_REQUIRE_SSHD").is_none(),
                "AVOCET_TEST_REQUIRE_SSHD is set, but sshd or ssh was not found"
            );
            eprintln!("AVOCET_E2E_SKIP: sshd or ssh was not found");
            return;
        };
        let root = test_root("git_ssh");
        let (repository, _) = released_repository(&root);
        let host_key = key_pair(&root.join("host"));
        let other_key = key_pair(&root.join("other"));
        let user_key = key_pair(&root.join("user"));
        fs::write(root.join("authorized"), format!("{user_key}\n")).unwrap();

        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let dir = root.to_str().unwrap();
        fs::write(
            root.join("sshd_config"),
            format!(
                "ListenAddress 127.0.0.1:{port}\nHostKey {dir}/host\nAuthorizedKeysFile {dir}/authorized\n\
                 StrictModes no\nUsePAM no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n\
                 PidFile none\n"
            ),
        )
        .unwrap();
        let log = fs::File::create(root.join("sshd.log")).unwrap();
        let _server = Server(
            Command::new(sshd)
                .args(["-D", "-e", "-f"])
                .arg(root.join("sshd_config"))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(log)
                .spawn()
                .unwrap(),
        );
        let started = (0..100).any(|_| {
            thread::sleep(Duration::from_millis(50));
            std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
        });
        let log = || fs::read_to_string(root.join("sshd.log")).unwrap_or_default();
        assert!(started, "sshd did not start: {}", log());

        // OpenSSH finds `~/.ssh` without HOME, so a client in front of the real one names the
        // test's files. It leaves `StrictHostKeyChecking` at its default, and only turns the
        // question about an unknown key into a refusal, because a test has nobody to answer it.
        fs::write(
            root.join("ssh_config"),
            format!(
                "UserKnownHostsFile {dir}/known_hosts\nGlobalKnownHostsFile /dev/null\n\
                 IdentityFile {dir}/user\nIdentitiesOnly yes\nIdentityAgent none\nBatchMode yes\n"
            ),
        )
        .unwrap();
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let wrapper = bin.join("ssh");
        let run_client = format!("{} -F {dir}/ssh_config", client.display());
        fs::write(&wrapper, format!("#!/bin/sh\nexec {run_client} \"$@\"\n")).unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());

        let unchecked =
            format!("{run_client} -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null");
        let hostile = hostile_folder(&root, &[("core.sshCommand", &unchecked)]);
        let known_hosts = root.join("known_hosts");
        let url = format!("ssh://127.0.0.1:{port}{}", repository.display());
        let env = [("PATH", path.as_str())];
        let injected = [env[0], ("GIT_SSH_COMMAND", unchecked.as_str())];

        for (case, known) in [
            ("unknown key", String::new()),
            ("changed key", format!("[127.0.0.1]:{port} {other_key}\n")),
        ] {
            fs::write(&known_hosts, &known).unwrap();
            for (folder, env) in [
                (&root, &env[..]),
                (&root, &injected[..]),
                (&hostile, &env[..]),
            ] {
                let outcome = read_remote(&root, &url, folder, env);
                assert!(
                    outcome.starts_with("error SOURCE_UNAVAILABLE"),
                    "{case} in {folder:?}: {outcome}"
                );
            }
            assert_eq!(fs::read_to_string(&known_hosts).unwrap(), known, "{case}");
        }
        assert!(!log().contains("Accepted publickey"), "{}", log());

        // The same server with its own key is readable, so the refusals come from the key.
        fs::write(&known_hosts, format!("[127.0.0.1]:{port} {host_key}\n")).unwrap();
        let outcome = read_remote(&root, &url, &root, &env);
        assert_eq!(outcome, "ok v0.1.0", "{}", log());
        remove_dir_all_force(&root);
    }
}
