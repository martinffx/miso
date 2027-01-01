use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use flate2::Compression;
use flate2::write::GzEncoder;
use miso_core::test_support::write_script;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

const TARGET: &str = "test-target";
const OLD: &str = "echo 'miso 0.2.0'";
const NEW: &str = "echo 'miso 0.3.0'";

fn new_version() -> Version {
    Version::new(0, 3, 0)
}

/// A release archive laid out as `release.yml` packs it, with `script` as its `miso`.
fn archive(script: &str) -> Vec<u8> {
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (name, contents) in [
        ("miso", format!("#!/bin/sh\n{script}\n")),
        ("LICENSE", "licence".into()),
    ] {
        let mut head = tar::Header::new_gnu();
        head.set_size(contents.len() as u64);
        head.set_mode(0o755);
        tar.append_data(&mut head, name, contents.as_bytes())
            .unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

fn checksum_file(bytes: &[u8]) -> String {
    let hex: String = Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{hex}  miso-{TARGET}.tar.gz\n")
}

async fn serve(server: &MockServer, file: &str, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(format!("/releases/{file}")))
        .and(header("user-agent", "miso"))
        .respond_with(response)
        .mount(server)
        .await;
}

/// A server publishing 0.3.0 with `archive` and `checksum`.
async fn publish(archive: Vec<u8>, checksum: String) -> MockServer {
    let server = MockServer::start().await;
    let asset = format!("download/v0.3.0/miso-{TARGET}.tar.gz");
    serve(
        &server,
        &format!("{asset}.sha256"),
        ResponseTemplate::new(200).set_body_string(checksum),
    )
    .await;
    serve(
        &server,
        &asset,
        ResponseTemplate::new(200).set_body_bytes(archive),
    )
    .await;
    server
}

async fn publish_script(script: &str) -> MockServer {
    let archive = archive(script);
    let checksum = checksum_file(&archive);
    publish(archive, checksum).await
}

fn releases(server: &MockServer) -> Releases {
    Releases::new(&format!("{}/releases", server.uri()))
}

/// A folder holding an installed `miso` that runs `script`.
fn installed(script: &str) -> (TempDir, PathBuf) {
    let dir = TempDir::new().unwrap();
    let exe = dir.path().canonicalize().unwrap().join("miso");
    write_script(&exe, script);
    (dir, exe)
}

/// Nothing but the binary and the lock: no part of a download is left behind.
fn assert_untouched(exe: &Path, before: &str) {
    assert_eq!(fs::read_to_string(exe).unwrap(), before);
    let mut names: Vec<_> = fs::read_dir(exe.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name != ".miso-update.lock")
        .collect();
    names.sort();
    assert_eq!(names, ["miso"]);
}

async fn install(releases: &Releases, exe: &Path) -> Result<Version, ReleaseError> {
    releases.install(&new_version(), TARGET, exe).await
}

#[tokio::test]
async fn a_bad_checksum_changes_nothing() {
    let server = publish(archive(NEW), checksum_file(b"something else")).await;
    let (_dir, exe) = installed(OLD);
    let before = fs::read_to_string(&exe).unwrap();

    let result = install(&releases(&server), &exe).await;

    assert!(matches!(result, Err(ReleaseError::Checksum)), "{result:?}");
    assert_untouched(&exe, &before);
}

#[tokio::test]
async fn an_oversized_archive_changes_nothing() {
    let server = publish_script(NEW).await;
    let (_dir, exe) = installed(OLD);
    let before = fs::read_to_string(&exe).unwrap();

    // Too large to download, then too large once unpacked.
    for (max_archive, max_binary) in [(16, 1 << 20), (1 << 20, 8)] {
        let mut releases = releases(&server);
        releases.max_archive = max_archive;
        releases.max_binary = max_binary;

        let result = install(&releases, &exe).await;

        assert!(
            matches!(result, Err(ReleaseError::TooLarge(_))),
            "{result:?}"
        );
        assert_untouched(&exe, &before);
    }
}

#[tokio::test]
async fn a_failed_probe_changes_nothing() {
    for script in ["exit 1", "echo 'miso 0.9.0'"] {
        let server = publish_script(script).await;
        let (_dir, exe) = installed(OLD);
        let before = fs::read_to_string(&exe).unwrap();

        let result = install(&releases(&server), &exe).await;

        assert!(
            matches!(
                result,
                Err(ReleaseError::Probe(_) | ReleaseError::WrongVersion(_))
            ),
            "{result:?}"
        );
        assert_untouched(&exe, &before);
    }
}

#[tokio::test]
async fn an_unwritable_folder_is_reported() {
    let server = publish_script(NEW).await;
    let (dir, exe) = installed(OLD);
    let before = fs::read_to_string(&exe).unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();

    let result = install(&releases(&server), &exe).await;

    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let Err(error @ ReleaseError::Unwritable { .. }) = result else {
        panic!("{result:?}");
    };
    let remedy = "curl -LsSf https://github.com/martinffx/miso/releases/latest/download/miso-installer.sh | sh";
    assert!(error.to_string().ends_with(remedy), "{error}");
    assert_untouched(&exe, &before);
}

#[tokio::test]
async fn a_symlinked_install_replaces_the_real_file() {
    let server = publish_script(NEW).await;
    let (_dir, exe) = installed(OLD);
    let links = TempDir::new().unwrap();
    let link = links.path().join("miso");
    std::os::unix::fs::symlink(&exe, &link).unwrap();

    let result = install(&releases(&server), &link).await;

    assert_eq!(result.unwrap(), new_version());
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    assert!(fs::read_to_string(&exe).unwrap().contains(NEW));
    assert_eq!(
        fs::metadata(&exe).unwrap().permissions().mode() & 0o7777,
        0o755
    );
}

#[tokio::test]
async fn a_stop_before_the_rename_leaves_the_old_binary() {
    let (dir, exe) = installed(OLD);
    let before = fs::read_to_string(&exe).unwrap();
    // The new binary keeps what the installed path held when it was probed, which is the last
    // thing before the rename.
    let seen = dir.path().join("seen");
    let server = publish_script(&format!(
        "cat '{}' > '{}'\n{NEW}",
        exe.display(),
        seen.display()
    ))
    .await;

    install(&releases(&server), &exe).await.unwrap();

    assert_eq!(fs::read_to_string(seen).unwrap(), before);
}

#[tokio::test]
async fn a_newer_version_on_disk_is_left_alone() {
    // Nothing is published: a download would fail.
    let server = MockServer::start().await;
    let (_dir, exe) = installed("echo 'miso 0.4.0'");
    let before = fs::read_to_string(&exe).unwrap();

    let result = install(&releases(&server), &exe).await;

    assert_eq!(result.unwrap(), Version::new(0, 4, 0));
    assert_untouched(&exe, &before);
}

#[tokio::test]
async fn no_published_release_is_not_an_error() {
    // GitHub redirects to the list of releases until one is published.
    for (location, latest) in [
        ("https://example.test/releases", None),
        (
            "https://example.test/releases/tag/v0.3.0",
            Some(new_version()),
        ),
    ] {
        let server = MockServer::start().await;
        serve(
            &server,
            "latest",
            ResponseTemplate::new(302).insert_header("location", location),
        )
        .await;

        assert_eq!(releases(&server).latest().await.unwrap(), latest);
    }
}
