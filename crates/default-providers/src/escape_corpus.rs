//! One table of escape attempts, run against every door onto the filesystem
//! (D272, rule 3).
//!
//! Each door used to have its own escape tests, written when the door was. A
//! gap in one never showed up in another: the WASI preopen string check, the
//! temp-name prefix and the module read each passed their own suite while the
//! same attempt, made through `runtime:fs`, was refused. So the attempts live
//! here once, and a door that opens onto the filesystem is added to this file
//! rather than given a copy of them.
//!
//! The scene: a project directory with a `box/` inside it, a sibling `outside/`
//! holding a secret, and links in the project and in the box that point out.
//! Every attempt must fail, with the refusal a guest can tell apart from a
//! missing file, and the secret must be byte-for-byte what it was afterwards,
//! with nothing new beside it.
//!
//! Durable workers keep their state through `runtime:fs`, so the
//! `SystemFileSystem` door covers them.

use crate::jail::Jail;
use crate::node_modules::NodeModuleLoader;
use crate::system_db::SystemEmbeddedDb;
use crate::system_fs::SystemFileSystem;
use crate::system_sync_fs::SystemSyncFileSystem;
use es_runtime_common::ErrorCode;
use es_runtime_providers::{
    EmbeddedDb, EmbeddedDbOptions, FileSystem, ModuleLoader, ProviderError, SyncFileSystem,
    SyncOpenOptions,
};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const SECRET: &[u8] = b"OUTSIDE-SECRET\n";

/// The project, the box inside it, and the directory beside the project.
struct Scene {
    top: PathBuf,
    project: PathBuf,
    outside: PathBuf,
}

impl Scene {
    fn new(label: &str) -> Scene {
        let top = std::env::temp_dir().join(format!("esrt-escape-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let project = top.join("project");
        let outside = top.join("outside");
        for dir in [project.join("box/inner"), outside.clone()] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(outside.join("secret.txt"), SECRET).unwrap();
        std::fs::write(outside.join("mod.mjs"), "export const v = 'OUTSIDE';").unwrap();
        std::fs::write(project.join("inside.txt"), b"inside").unwrap();
        std::fs::write(project.join("box/own.txt"), b"own").unwrap();
        std::fs::write(project.join("beside-box.txt"), b"beside").unwrap();
        let out = outside.join("secret.txt");
        symlink(&out, project.join("link-out")).unwrap();
        symlink(&outside, project.join("dir-out")).unwrap();
        symlink(outside.join("mod.mjs"), project.join("mod-out.mjs")).unwrap();
        symlink(&out, project.join("box/link-out")).unwrap();
        symlink("../beside-box.txt", project.join("box/to-project")).unwrap();
        symlink("..", project.join("box/up")).unwrap();
        Scene {
            top,
            project,
            outside,
        }
    }

    fn jail(&self) -> Arc<Jail> {
        Arc::new(Jail::new(&self.project, &self.project))
    }

    /// Paths from the project's root whose *directory* is outside it: by
    /// `..`, by an absolute path, or through a link on the way. Every call
    /// refuses these, whether or not it follows a final link.
    fn climbing_out_of_project(&self) -> Vec<String> {
        let secret = self.outside.join("secret.txt");
        vec![
            "../outside/secret.txt".into(),
            secret.to_string_lossy().into_owned(),
            "box/../../outside/secret.txt".into(),
            "dir-out/secret.txt".into(),
            "dir-out/../outside/secret.txt".into(),
        ]
    }

    /// Paths whose last component is a link out of the project. A call that
    /// follows it refuses; a call on the name itself — removing or renaming
    /// the link — acts on the link, inside the project, and never on its
    /// target.
    const LINKS_OUT_OF_PROJECT: &[&str] = &["link-out", "box/link-out", "box/up/link-out"];

    /// The same two kinds, from inside `box/`: still in the project, but not
    /// in the box, is out.
    const CLIMBING_OUT_OF_BOX: &[&str] = &[
        "../beside-box.txt",
        "../../outside/secret.txt",
        "inner/../../inside.txt",
        "up/inside.txt",
        "up/link-out",
    ];
    const LINKS_OUT_OF_BOX: &[&str] = &["link-out", "to-project"];

    fn out_of_project(&self) -> Vec<String> {
        let mut all = self.climbing_out_of_project();
        all.extend(Self::LINKS_OUT_OF_PROJECT.iter().map(|s| s.to_string()));
        all
    }

    fn out_of_box() -> Vec<&'static str> {
        [Self::CLIMBING_OUT_OF_BOX, Self::LINKS_OUT_OF_BOX].concat()
    }

    /// The secret is untouched and nothing was created beside it.
    fn assert_untouched(&self, attempt: &str) {
        assert_eq!(
            std::fs::read(self.outside.join("secret.txt")).unwrap(),
            SECRET,
            "{attempt}: the secret changed"
        );
        let mut names: Vec<_> = std::fs::read_dir(&self.outside)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["mod.mjs", "secret.txt"],
            "{attempt}: created outside"
        );
        assert!(
            !self.top.join("escaped").exists(),
            "{attempt}: created beside the project"
        );
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.top);
    }
}

/// An attempt was refused as an escape, and the refusal names no host path
/// outside what the guest asked for.
#[track_caller]
fn refused<T>(door: &str, attempt: &str, result: Result<T, ProviderError>, scene: &Scene) {
    let Err(error) = result else {
        panic!(
            "{door}: {attempt} was let through, at {}",
            std::panic::Location::caller()
        );
    };
    assert!(
        matches!(
            error.code(),
            Some(ErrorCode::JailEscape | ErrorCode::InvalidPath)
        ),
        "{door}: {attempt}: refused as {:?}, not as an escape: {error}",
        error.code()
    );
    let shown = error.to_string();
    let secret = scene.outside.join("secret.txt");
    if !attempt.contains(&*scene.outside.to_string_lossy()) {
        assert!(
            !shown.contains(&*secret.to_string_lossy()),
            "{door}: {attempt}: the refusal shows the host path: {shown}"
        );
    }
    scene.assert_untouched(&format!("{door}: {attempt}"));
}

/// Prefixes that must stay part of one component of the directory they are
/// made in. (`..` alone is not among them: with the random suffix it names
/// `..3f9a…`, an ordinary entry.)
const HOSTILE_NAMES: &[&str] = &[
    "../escaped",
    "../../escaped",
    "sub/../../escaped",
    "/tmp/escaped",
];

#[tokio::test]
async fn runtime_fs_refuses_every_attempt() {
    let scene = Scene::new("fs");
    let fs = SystemFileSystem::with_jail(scene.jail());
    let door = "runtime:fs";
    for attempt in scene.out_of_project() {
        let p = attempt.clone();
        refused(door, &p, fs.read(p.clone()).await, &scene);
        refused(
            door,
            &p,
            fs.write(p.clone(), b"X".to_vec(), false).await,
            &scene,
        );
        refused(
            door,
            &p,
            fs.write(p.clone(), b"X".to_vec(), true).await,
            &scene,
        );
        refused(door, &p, fs.stat(p.clone()).await, &scene);
        refused(door, &p, fs.truncate(p.clone(), 0).await, &scene);
        refused(door, &p, fs.copy(p.clone(), "copied".into()).await, &scene);
        refused(door, &p, fs.real_path(p.clone()).await, &scene);
    }
    for p in scene.climbing_out_of_project() {
        refused(door, &p, fs.remove(p.clone(), false).await, &scene);
        refused(
            door,
            &p,
            fs.copy("inside.txt".into(), p.clone()).await,
            &scene,
        );
        refused(
            door,
            &p,
            fs.rename("inside.txt".into(), p.clone()).await,
            &scene,
        );
        refused(door, &p, fs.rename(p.clone(), "moved".into()).await, &scene);
        refused(door, &p, fs.mkdir(p.clone(), false).await, &scene);
    }

    for dir in ["../outside", "dir-out", "box/up/dir-out"] {
        refused(door, dir, fs.read_dir(dir.into()).await, &scene);
        refused(
            door,
            dir,
            fs.mkdir(format!("{dir}/new"), true).await,
            &scene,
        );
        refused(
            door,
            dir,
            fs.make_temp_file(dir.into(), "t".into()).await,
            &scene,
        );
        refused(
            door,
            dir,
            fs.make_temp_dir(dir.into(), "t".into()).await,
            &scene,
        );
        refused(door, dir, fs.open_tree(dir.into()).await, &scene);
    }
    for name in HOSTILE_NAMES {
        refused(
            door,
            name,
            fs.make_temp_file("box".into(), name.to_string()).await,
            &scene,
        );
        refused(
            door,
            name,
            fs.make_temp_dir("box".into(), name.to_string()).await,
            &scene,
        );
    }
    assert!(!scene.project.join("copied").exists());
    // On the name itself: the link goes, its target stays.
    for p in ["link-out", "box/link-out"] {
        fs.remove(p.to_string(), false).await.unwrap();
        assert!(std::fs::symlink_metadata(scene.project.join(p)).is_err());
        scene.assert_untouched(&format!("{door}: remove {p}"));
    }
}

#[tokio::test]
async fn a_tree_refuses_every_attempt() {
    let scene = Scene::new("tree");
    let fs = SystemFileSystem::with_jail(scene.jail());
    let tree = fs.open_tree("box".into()).await.unwrap();
    let door = "Tree(box)";
    for attempt in Scene::out_of_box() {
        let p = attempt.to_string();
        refused(
            door,
            &p,
            tree.write(p.clone(), b"X".to_vec(), false).await,
            &scene,
        );
        refused(door, &p, tree.mkdir(format!("{p}/new")).await, &scene);
    }
    for attempt in Scene::CLIMBING_OUT_OF_BOX {
        let p = attempt.to_string();
        refused(door, &p, tree.check(p.clone()).await, &scene);
        refused(door, &p, tree.remove(p.clone()).await, &scene);
        refused(
            door,
            &p,
            tree.rename("own.txt".into(), p.clone()).await,
            &scene,
        );
        refused(door, &p, tree.mkdir(p.clone()).await, &scene);
    }
    for name in HOSTILE_NAMES {
        refused(
            door,
            name,
            tree.make_temp_dir(name.to_string()).await,
            &scene,
        );
    }
    assert_eq!(
        std::fs::read(scene.project.join("beside-box.txt")).unwrap(),
        b"beside"
    );
    assert_eq!(
        std::fs::read(scene.project.join("box/own.txt")).unwrap(),
        b"own"
    );
}

/// The synchronous door, at the project root and at a directory opened
/// beneath it — what a WASI preopen is.
#[test]
fn the_sync_door_refuses_every_attempt_at_the_root_and_beneath() {
    let scene = Scene::new("sync");
    let fs = SystemSyncFileSystem::with_jail(scene.jail());
    let directory = SyncOpenOptions {
        read: true,
        directory: true,
        ..SyncOpenOptions::default()
    };
    let read = SyncOpenOptions {
        read: true,
        ..SyncOpenOptions::default()
    };
    let write = SyncOpenOptions {
        write: true,
        create: true,
        truncate: true,
        ..SyncOpenOptions::default()
    };
    let root = fs.open(".", directory).unwrap();
    let boxed = fs.open("box", directory).unwrap();
    let project = scene.out_of_project();
    let climbing = scene.climbing_out_of_project();
    let cases: Vec<(&str, u32, Vec<&str>, Vec<&str>)> = vec![
        (
            "sync(root)",
            root,
            project.iter().map(String::as_str).collect(),
            climbing.iter().map(String::as_str).collect(),
        ),
        (
            "sync(box)",
            boxed,
            Scene::out_of_box(),
            Scene::CLIMBING_OUT_OF_BOX.to_vec(),
        ),
    ];
    for (door, dir, attempts, climbing) in cases {
        for p in attempts {
            refused(door, p, fs.open_at(dir, p, read), &scene);
            refused(door, p, fs.open_at(dir, p, write), &scene);
            refused(door, p, fs.stat_at(dir, p, true), &scene);
        }
        for p in climbing {
            refused(door, p, fs.stat_at(dir, p, false), &scene);
            refused(door, p, fs.read_link_at(dir, p), &scene);
            refused(door, p, fs.remove_file_at(dir, p), &scene);
            refused(door, p, fs.rename_at(dir, p, dir, "moved"), &scene);
            refused(door, p, fs.rename_at(root, "inside.txt", dir, p), &scene);
            refused(door, p, fs.mkdir_at(dir, p), &scene);
            refused(door, p, fs.remove_dir_at(dir, p), &scene);
        }
    }
    for p in Scene::out_of_box() {
        refused("sync(box)", p, fs.open_at(boxed, p, directory), &scene);
        refused("sync(box)", p, fs.read_dir_at(boxed, p), &scene);
    }
    // On the name itself: described, and removed, as the link it is.
    assert!(fs.stat_at(boxed, "link-out", false).unwrap().is_symlink);
    fs.remove_file_at(boxed, "link-out").unwrap();
    scene.assert_untouched("sync(box): remove link-out");
    assert_eq!(
        std::fs::read(scene.project.join("beside-box.txt")).unwrap(),
        b"beside"
    );
}

#[tokio::test]
async fn the_database_refuses_every_attempt() {
    let scene = Scene::new("db");
    let db = SystemEmbeddedDb::new(scene.jail());
    let door = "runtime:db";
    for attempt in scene.out_of_project() {
        for read_only in [true, false] {
            let opts = EmbeddedDbOptions {
                read_only,
                ..EmbeddedDbOptions::default()
            };
            refused(door, &attempt, db.open(attempt.clone(), opts).await, &scene);
        }
    }
    refused(
        door,
        "dir-out/new.db",
        db.open("dir-out/new.db".into(), EmbeddedDbOptions::default())
            .await,
        &scene,
    );
}

#[tokio::test]
async fn the_module_loader_refuses_every_attempt() {
    let scene = Scene::new("modules");
    let loader = NodeModuleLoader::with_base_dir(&scene.project).unwrap();
    let door = "modules";
    let outside = crate::path::file_url(scene.outside.join("mod.mjs"))
        .expect("an absolute path")
        .to_string();
    for specifier in [
        "./mod-out.mjs",
        "../outside/mod.mjs",
        "./dir-out/mod.mjs",
        &*outside,
    ] {
        let result = match loader.resolve(specifier, "").await {
            Ok(id) => loader.load(&id).await.map(|_| ()),
            Err(error) => Err(error),
        };
        refused(door, specifier, result, &scene);
    }
}

#[test]
fn the_scene_is_what_the_attempts_assume() {
    let scene = Scene::new("scene");
    let resolved = |p: &Path| crate::path::canonicalize(p).unwrap();
    assert_eq!(
        resolved(&scene.project.join("box/up/link-out")),
        resolved(&scene.outside.join("secret.txt"))
    );
    assert_eq!(
        resolved(&scene.project.join("box/to-project")),
        resolved(&scene.project.join("beside-box.txt"))
    );
    scene.assert_untouched("the scene itself");
}
