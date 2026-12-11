// Copyright (c) 2026 Just a Nerd
// SPDX-License-Identifier: BUSL-1.1

//! Plugin-stage watcher.
//!
//! Polls a stage directory for new plugin bundles, extracts
//! them, and feeds the extracted bundle through the same
//! admission gate boot-time discovery uses. One gate; no
//! bypass.
//!
//! The stage directory is a write-only drop target for
//! operators. Operators copy a signed bundle archive (the
//! `.tar.gz` / `.tar.xz` / `.zip` shape `evo-plugin-tool pack`
//! produces) into the directory; the framework polls, detects
//! stable writes (size unchanged across two consecutive ticks),
//! and processes the bundle. Successful admission consumes the
//! archive. Failed admission moves the archive to
//! `<stage>/rejected/<reason-slug>/<filename>` plus a sibling
//! `<filename>.reason.txt` describing the failure.
//!
//! Extraction streams each file to disk and applies only its
//! permission bits (`0o777`): setuid, setgid and sticky bits in an
//! archive are dropped, for zip as for tar. A bundle may extract to
//! at most 256 MiB, all its files together; one that would extract
//! to more is rejected under `extract-failed`, a zip once its
//! written bytes pass the limit and a tar before the entry that
//! would pass it is written.
//!
//! Whoever may drop bundles may write anywhere in the stage
//! directory, so the watcher does its work elsewhere and does not
//! follow a symlink there. Archives are extracted under
//! `<plugin_data_root>/.stage-work`, a directory only the steward
//! can enter; a plugin data root inside the stage directory is
//! refused. A staged archive, `rejected/`, its reason directories
//! and the reason files are each opened without following a
//! symlink: a symlink in place of one is refused, except at a
//! reason file, where the file replaces it. Zip entries are created
//! afresh, never through an existing path.
//!
//! A bundle for a plugin that is admitted, and whose directory
//! `<plugin_data_root>/<plugin.name>/` exists, is rejected under
//! `upgrade_not_supported`, and that directory is left as it
//! was: the watcher does not replace an admitted plugin.
//!
//! The watcher keeps no in-memory state across restarts: every
//! tick is a fresh directory scan. A bundle that arrived during
//! a previous boot but was not consumed sits in the stage
//! directory until the next tick picks it up.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use evo_plugin_sdk::Manifest;
use nix::errno::Errno;
use nix::fcntl::{openat, renameat, OFlag};
use nix::sys::stat::{mkdirat, Mode};
use nix::unistd::{unlinkat, UnlinkatFlags};
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;
use tokio::time::interval;

use crate::admission::AdmissionEngine;

/// Bounded shape of a tick's "stability snapshot" of one
/// staged archive: the size at the most recent observation,
/// retained tick-to-tick so the next tick can confirm
/// stability before triggering install.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ArchiveSnapshot {
    size: u64,
}

/// Reasons a staged bundle failed to install. Each variant
/// produces a slug used as the rejected-subdirectory name; the
/// human-readable message lands in the sibling
/// `<filename>.reason.txt` file.
#[derive(Debug)]
enum RejectReason {
    UnsupportedExtension,
    ExtractFailed(String),
    ManifestMissing,
    ManifestInvalid(String),
    AdmissionFailed(String),
    UpgradeNotSupported(String),
    InternalError(String),
}

impl RejectReason {
    fn slug(&self) -> &'static str {
        match self {
            RejectReason::UnsupportedExtension => "unsupported-extension",
            RejectReason::ExtractFailed(_) => "extract-failed",
            RejectReason::ManifestMissing => "manifest-missing",
            RejectReason::ManifestInvalid(_) => "manifest-invalid",
            RejectReason::AdmissionFailed(_) => "admission-failed",
            RejectReason::UpgradeNotSupported(_) => "upgrade_not_supported",
            RejectReason::InternalError(_) => "internal-error",
        }
    }

    fn message(&self) -> String {
        match self {
            RejectReason::UnsupportedExtension => {
                "Bundle archive extension not recognised. Use .tar.gz, .tgz, .tar.xz, .txz, or .zip.".to_string()
            }
            RejectReason::ExtractFailed(detail) => {
                format!("Archive extraction failed: {detail}")
            }
            RejectReason::ManifestMissing => {
                "Bundle does not contain manifest.toml at the bundle root.".to_string()
            }
            RejectReason::ManifestInvalid(detail) => {
                format!("Bundle manifest.toml is invalid: {detail}")
            }
            RejectReason::AdmissionFailed(detail) => {
                format!("Admission engine refused the bundle: {detail}")
            }
            RejectReason::UpgradeNotSupported(name) => {
                format!(
                    "Plugin {name} is admitted; the stage does not replace \
                     an admitted plugin. Its install was left as it was."
                )
            }
            RejectReason::InternalError(detail) => {
                format!("Internal error processing bundle: {detail}")
            }
        }
    }
}

/// Configuration handed to the watcher at construction.
#[derive(Debug, Clone)]
pub struct PluginStageConfig {
    /// Stage directory the watcher polls.
    pub stage_dir: PathBuf,
    /// Root under which extracted bundles are installed
    /// (`<plugin_data_root>/<plugin.name>/...`).
    pub plugin_data_root: PathBuf,
    /// Runtime directory passed through to the admission
    /// engine (`<runtime_dir>/<plugin.name>.sock`).
    pub runtime_dir: PathBuf,
    /// Polling interval. Default 1s.
    pub poll_interval: Duration,
}

/// Stage-directory watcher. Construct with
/// [`PluginStageWatcher::new`]; spawn its polling task with
/// [`PluginStageWatcher::start`]. The returned [`JoinHandle`]
/// completes when the watcher's shutdown signal is observed
/// (today: when the engine handle is dropped or the runtime
/// shuts down).
pub struct PluginStageWatcher {
    config: PluginStageConfig,
    engine: Arc<AsyncMutex<AdmissionEngine>>,
}

impl PluginStageWatcher {
    /// Construct a watcher bound to the configured stage
    /// directory and the supplied admission engine handle.
    pub fn new(
        config: PluginStageConfig,
        engine: Arc<AsyncMutex<AdmissionEngine>>,
    ) -> Self {
        Self { config, engine }
    }

    /// Spawn the polling loop on the current tokio runtime.
    /// Returns a [`JoinHandle`] that completes when the loop
    /// exits.
    pub fn start(self) -> JoinHandle<()> {
        tokio::spawn(async move {
            self.run().await;
        })
    }

    async fn run(self) {
        // Best-effort directory creation: if the stage dir
        // doesn't exist, create it. If creation fails the
        // operator's first tick logs the read error; the
        // watcher continues polling so a later mkdir works.
        if let Err(e) = fs::create_dir_all(&self.config.stage_dir) {
            tracing::warn!(
                stage_dir = %self.config.stage_dir.display(),
                error = %e,
                "plugin stage: cannot create stage directory; \
                 will retry on each tick"
            );
        }

        tracing::info!(
            stage_dir = %self.config.stage_dir.display(),
            poll_interval_ms = self.config.poll_interval.as_millis() as u64,
            "plugin stage: watcher started"
        );

        // Tick-to-tick snapshot of staged archive sizes. A
        // bundle is only processed when this tick observes the
        // same size we recorded on the previous tick — that's
        // the operator's write completing.
        let mut last_seen: HashMap<PathBuf, ArchiveSnapshot> = HashMap::new();

        let mut ticker = interval(self.config.poll_interval);
        loop {
            ticker.tick().await;
            let observed = match scan_stage_dir(&self.config.stage_dir) {
                Ok(o) => o,
                Err(e) => {
                    tracing::warn!(
                        stage_dir = %self.config.stage_dir.display(),
                        error = %e,
                        "plugin stage: scan failed; will retry on next tick"
                    );
                    continue;
                }
            };

            let mut next_seen: HashMap<PathBuf, ArchiveSnapshot> =
                HashMap::with_capacity(observed.len());
            for (path, snapshot) in observed {
                let prior = last_seen.get(&path).copied();
                if Some(snapshot) == prior {
                    // Size unchanged across two consecutive
                    // ticks: write has stabilised. Process it.
                    self.process_archive(&path).await;
                    // Don't re-track this path: it's either
                    // consumed or moved to rejected/. If a new
                    // archive appears at the same path next
                    // tick, the next-seen map starts fresh.
                } else {
                    next_seen.insert(path, snapshot);
                }
            }
            last_seen = next_seen;
        }
    }

    /// Process a single stable archive: extract, admit, consume
    /// or reject.
    async fn process_archive(&self, archive: &Path) {
        tracing::info!(
            archive = %archive.display(),
            "plugin stage: stable archive observed; processing"
        );

        let work_dir = match self.work_root().and_then(|root| {
            tempdir(&root, "extract").map_err(|e| e.to_string())
        }) {
            Ok(d) => d,
            Err(e) => {
                self.reject(
                    archive,
                    RejectReason::InternalError(format!(
                        "cannot create work directory: {e}"
                    )),
                );
                return;
            }
        };

        // Extract the archive into the work dir.
        if let Err(e) = extract_archive(archive, &work_dir) {
            self.reject(archive, e);
            // Best-effort cleanup of the partial extraction
            // (don't propagate errors past the work dir).
            let _ = fs::remove_dir_all(&work_dir);
            return;
        }

        // Resolve the bundle root inside the work dir. The
        // archive may unpack as a single subdirectory (the
        // common case from `evo-plugin-tool pack`) or as the
        // bundle's files at the work dir root. Both shapes are
        // accepted.
        let bundle_root = match resolve_bundle_root(&work_dir) {
            Ok(r) => r,
            Err(e) => {
                self.reject(archive, e);
                let _ = fs::remove_dir_all(&work_dir);
                return;
            }
        };

        // Read the manifest to get the plugin canonical name
        // (the install destination directory name).
        let manifest_path = bundle_root.join("manifest.toml");
        if !manifest_path.is_file() {
            self.reject(archive, RejectReason::ManifestMissing);
            let _ = fs::remove_dir_all(&work_dir);
            return;
        }
        let manifest_text = match fs::read_to_string(&manifest_path) {
            Ok(t) => t,
            Err(e) => {
                self.reject(
                    archive,
                    RejectReason::InternalError(format!(
                        "reading manifest: {e}"
                    )),
                );
                let _ = fs::remove_dir_all(&work_dir);
                return;
            }
        };
        let manifest = match Manifest::from_toml(&manifest_text) {
            Ok(m) => m,
            Err(e) => {
                self.reject(
                    archive,
                    RejectReason::ManifestInvalid(e.to_string()),
                );
                let _ = fs::remove_dir_all(&work_dir);
                return;
            }
        };
        let plugin_name = manifest.plugin.name.clone();

        // The engine is held from here through admission, so no
        // other path admits this plugin between the check below
        // and the install.
        let mut engine_guard = self.engine.lock().await;

        // Install the extracted bundle into
        // `<plugin_data_root>/<plugin_name>/`. An admitted
        // plugin installed there is not replaced: the replace
        // below deletes the install, `state/` and
        // `credentials/` included, and admission then refuses
        // the duplicate, so the plugin would lose its install.
        // A prior install of a plugin that is not admitted is
        // replaced (the new bundle wins).
        let install_dir = self.config.plugin_data_root.join(&plugin_name);
        if install_dir.exists()
            && engine_guard.router().contains_plugin(&plugin_name)
        {
            drop(engine_guard);
            self.reject(
                archive,
                RejectReason::UpgradeNotSupported(plugin_name),
            );
            let _ = fs::remove_dir_all(&work_dir);
            return;
        }
        if install_dir.exists() {
            if let Err(e) = fs::remove_dir_all(&install_dir) {
                self.reject(
                    archive,
                    RejectReason::InternalError(format!(
                        "removing prior install at {}: {e}",
                        install_dir.display()
                    )),
                );
                let _ = fs::remove_dir_all(&work_dir);
                return;
            }
        }
        if let Err(e) = fs::create_dir_all(&install_dir) {
            self.reject(
                archive,
                RejectReason::InternalError(format!(
                    "creating install dir {}: {e}",
                    install_dir.display()
                )),
            );
            let _ = fs::remove_dir_all(&work_dir);
            return;
        }
        if let Err(e) = copy_dir_contents(&bundle_root, &install_dir) {
            self.reject(
                archive,
                RejectReason::InternalError(format!(
                    "copying bundle into {}: {e}",
                    install_dir.display()
                )),
            );
            let _ = fs::remove_dir_all(&work_dir);
            let _ = fs::remove_dir_all(&install_dir);
            return;
        }

        // Best-effort cleanup of the work directory before we
        // hand off to admission. Failure here is non-fatal.
        let _ = fs::remove_dir_all(&work_dir);

        // Run the admission gate.
        let admit_result = engine_guard
            .admit_out_of_process_from_directory(
                &install_dir,
                &self.config.runtime_dir,
            )
            .await;
        drop(engine_guard);

        match admit_result {
            Ok(()) => {
                tracing::info!(
                    plugin = %plugin_name,
                    archive = %archive.display(),
                    "plugin stage: admitted from staged bundle; \
                     consuming archive"
                );
                if let Err(e) = fs::remove_file(archive) {
                    tracing::warn!(
                        archive = %archive.display(),
                        error = %e,
                        "plugin stage: admission succeeded but \
                         archive removal failed; the next tick \
                         will see the archive again and skip it \
                         because the install dir is up-to-date \
                         (admission engine refuses duplicate \
                         shelf admission)"
                    );
                }
            }
            Err(e) => {
                self.reject(
                    archive,
                    RejectReason::AdmissionFailed(e.to_string()),
                );
                // Roll back the partial install — the
                // admission engine refused, so the framework
                // does not own this plugin.
                let _ = fs::remove_dir_all(&install_dir);
            }
        }
    }

    /// The directory archives are extracted under:
    /// `<plugin_data_root>/.stage-work`, owner-only. Refused when it
    /// would lie inside the stage directory, which others may write.
    fn work_root(&self) -> Result<PathBuf, String> {
        let data_root = &self.config.plugin_data_root;
        fs::create_dir_all(data_root)
            .map_err(|e| format!("creating {}: {e}", data_root.display()))?;
        let data_root = fs::canonicalize(data_root)
            .map_err(|e| format!("resolving {}: {e}", data_root.display()))?;
        let stage_dir = &self.config.stage_dir;
        let stage_dir = fs::canonicalize(stage_dir)
            .map_err(|e| format!("resolving {}: {e}", stage_dir.display()))?;
        let root = data_root.join(".stage-work");
        if root.starts_with(&stage_dir) {
            return Err(format!(
                "the work directory {} is inside the stage directory {}; \
                 the plugin data root must lie outside it",
                root.display(),
                stage_dir.display()
            ));
        }
        match fs::DirBuilder::new().mode(0o700).create(&root) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("creating {}: {e}", root.display())),
        }
        let is_dir = fs::symlink_metadata(&root)
            .map(|m| m.is_dir())
            .map_err(|e| format!("reading {}: {e}", root.display()))?;
        if !is_dir {
            return Err(format!("{} is not a directory", root.display()));
        }
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("restricting {}: {e}", root.display()))?;
        Ok(root)
    }

    /// Move the staged archive to
    /// `<stage>/rejected/<reason-slug>/<filename>` plus a
    /// sibling `<filename>.reason.txt`. Best-effort: any
    /// failure here is logged but does not propagate (the
    /// archive remains where it is and the next tick picks it
    /// up again, which is logged as duplicate processing —
    /// not catastrophic). A symlink at `rejected/` or at the
    /// reason directory is refused; one at the reason file is
    /// replaced by the file.
    fn reject(&self, archive: &Path, reason: RejectReason) {
        let slug = reason.slug();
        let message = reason.message();
        tracing::warn!(
            archive = %archive.display(),
            reason_slug = slug,
            reason = %message,
            "plugin stage: rejecting bundle"
        );

        // The archive is a file directly in the stage directory.
        let filename = match archive.file_name() {
            Some(n) => n.to_owned(),
            None => return,
        };
        let mut reason_name = filename.clone();
        reason_name.push(".reason.txt");

        let rejected_dir = self.config.stage_dir.join("rejected").join(slug);
        let (stage, rejected) = match NoFollowDir::open(&self.config.stage_dir)
            .and_then(|stage| {
                let rejected = stage.subdir(OsStr::new("rejected"))?;
                let rejected = rejected.subdir(OsStr::new(slug))?;
                Ok((stage, rejected))
            }) {
            Ok(dirs) => dirs,
            Err(e) => {
                // LOGGING.md §2: warn (recoverable; the archive stays
                // staged and the next tick tries to file it again).
                tracing::warn!(
                    rejected_dir = %rejected_dir.display(),
                    error = %e,
                    "plugin stage: cannot create rejected directory"
                );
                return;
            }
        };
        let dest = rejected_dir.join(&filename);
        let reason_file = rejected_dir.join(&reason_name);

        if let Err(e) = stage.rename(&filename, &rejected, &filename) {
            tracing::warn!(
                archive = %archive.display(),
                dest = %dest.display(),
                error = %e,
                "plugin stage: cannot move rejected archive; \
                 attempting copy + remove"
            );
            // Fall back to copy + remove for cross-filesystem
            // moves.
            if let Err(copy_err) =
                stage.copy_file(&filename, &rejected, &filename)
            {
                tracing::warn!(
                    archive = %archive.display(),
                    dest = %dest.display(),
                    error = %copy_err,
                    "plugin stage: copy + remove fallback also \
                     failed; archive remains in stage"
                );
                return;
            }
            let _ = stage.remove_file(&filename);
        }
        if let Err(e) = rejected
            .replace_file(&reason_name)
            .and_then(|mut f| f.write_all(message.as_bytes()))
        {
            tracing::warn!(
                reason_file = %reason_file.display(),
                error = %e,
                "plugin stage: cannot write reason file"
            );
        }
    }
}

/// Scan `stage_dir` for archive-shaped files; return their
/// paths and current sizes. Subdirectories (including
/// `rejected/`) are skipped.
fn scan_stage_dir(
    stage_dir: &Path,
) -> Result<Vec<(PathBuf, ArchiveSnapshot)>, std::io::Error> {
    if !stage_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(stage_dir)? {
        let entry = entry?;
        let path = entry.path();
        let metadata = entry.metadata()?;
        if !metadata.is_file() {
            continue;
        }
        if !looks_like_archive(&path) {
            continue;
        }
        out.push((
            path,
            ArchiveSnapshot {
                size: metadata.len(),
            },
        ));
    }
    Ok(out)
}

/// True when the path's filename ends in one of the bundle
/// archive extensions the framework accepts.
fn looks_like_archive(path: &Path) -> bool {
    let name = match path.file_name().and_then(|s| s.to_str()) {
        Some(n) => n.to_ascii_lowercase(),
        None => return false,
    };
    name.ends_with(".tar.gz")
        || name.ends_with(".tgz")
        || name.ends_with(".tar.xz")
        || name.ends_with(".txz")
        || name.ends_with(".zip")
}

/// A directory held open by descriptor. Names are resolved inside
/// it, and a symlink in a name's place is refused or replaced,
/// never followed: a link planted in the stage directory must not
/// steer the steward's writes outside it.
struct NoFollowDir(OwnedFd);

impl NoFollowDir {
    /// Open the configured directory `path`, resolved as given.
    fn open(path: &Path) -> std::io::Result<Self> {
        nix::fcntl::open(
            path,
            OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC,
            Mode::empty(),
        )
        .map(Self)
        .map_err(Into::into)
    }

    /// The subdirectory `name`, created when absent.
    fn subdir(&self, name: &OsStr) -> std::io::Result<Self> {
        match mkdirat(&self.0, name, Mode::from_bits_truncate(0o777)) {
            Ok(()) | Err(Errno::EEXIST) => {}
            Err(e) => return Err(e.into()),
        }
        openat(
            &self.0,
            name,
            OFlag::O_RDONLY
                | OFlag::O_DIRECTORY
                | OFlag::O_NOFOLLOW
                | OFlag::O_CLOEXEC,
            Mode::empty(),
        )
        .map(Self)
        .map_err(Into::into)
    }

    /// Open the file `name` for reading.
    fn open_file(&self, name: &OsStr) -> std::io::Result<fs::File> {
        openat(
            &self.0,
            name,
            OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            Mode::empty(),
        )
        .map(fs::File::from)
        .map_err(Into::into)
    }

    /// Create the file `name` afresh for writing. Whatever was at
    /// `name` is removed first; a symlink is removed, not followed.
    fn replace_file(&self, name: &OsStr) -> std::io::Result<fs::File> {
        self.remove_file(name)?;
        openat(
            &self.0,
            name,
            OFlag::O_WRONLY
                | OFlag::O_CREAT
                | OFlag::O_EXCL
                | OFlag::O_NOFOLLOW
                | OFlag::O_CLOEXEC,
            Mode::from_bits_truncate(0o666),
        )
        .map(fs::File::from)
        .map_err(Into::into)
    }

    /// Remove the file or symlink `name`; an absent one is fine.
    fn remove_file(&self, name: &OsStr) -> std::io::Result<()> {
        match unlinkat(&self.0, name, UnlinkatFlags::NoRemoveDir) {
            Ok(()) | Err(Errno::ENOENT) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// Move `name` to `to_name` in `to`, replacing what is there.
    fn rename(
        &self,
        name: &OsStr,
        to: &NoFollowDir,
        to_name: &OsStr,
    ) -> std::io::Result<()> {
        renameat(&self.0, name, &to.0, to_name).map_err(Into::into)
    }

    /// Copy the file `name` to `to_name` in `to`, replacing what is
    /// there.
    fn copy_file(
        &self,
        name: &OsStr,
        to: &NoFollowDir,
        to_name: &OsStr,
    ) -> std::io::Result<()> {
        let mut from = self.open_file(name)?;
        let mut into = to.replace_file(to_name)?;
        std::io::copy(&mut from, &mut into).map(|_| ())
    }
}

/// Write `bytes` as the file `name` directly in the stage directory
/// `stage_dir`, for the watcher to pick up, and return its path.
/// `name` is a single file name. Whatever was at `name` is removed
/// first; a symlink there is removed, not followed.
pub(crate) fn write_staged_file(
    stage_dir: &Path,
    name: &str,
    bytes: &[u8],
) -> std::io::Result<PathBuf> {
    if name.is_empty() || name.contains('/') || name == "." || name == ".." {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{name:?} is not a file name"),
        ));
    }
    let mut file =
        NoFollowDir::open(stage_dir)?.replace_file(OsStr::new(name))?;
    file.write_all(bytes)?;
    Ok(stage_dir.join(name))
}

/// Create a unique owner-only subdirectory under `parent` with the
/// given prefix. Used for ephemeral extraction work.
fn tempdir(parent: &Path, prefix: &str) -> std::io::Result<PathBuf> {
    fs::create_dir_all(parent)?;
    for attempt in 0..32 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let candidate =
            parent.join(format!(".{prefix}.{nanos:x}.{attempt:02x}"));
        match fs::DirBuilder::new().mode(0o700).create(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not allocate unique temp directory after 32 attempts",
    ))
}

/// Open a staged archive for reading. The scan offers regular
/// files only; a symlink put in an archive's place since is refused,
/// not followed.
fn open_archive(archive: &Path) -> Result<fs::File, RejectReason> {
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(archive)
        .map_err(|e| RejectReason::ExtractFailed(format!("open archive: {e}")))
}

/// The most bytes one staged bundle may extract to, all its files
/// together. The largest bundle shipped today extracts to about
/// 22 MiB.
const MAX_EXTRACTED_BYTES: u64 = 256 * 1024 * 1024;

/// Extract `archive` into `dest`. Format dispatched by the
/// archive's filename extension. On success the bundle's
/// contents are reachable under `dest` (possibly inside one
/// subdirectory; [`resolve_bundle_root`] handles both shapes).
fn extract_archive(archive: &Path, dest: &Path) -> Result<(), RejectReason> {
    extract_archive_within(archive, dest, MAX_EXTRACTED_BYTES)
}

/// The refusal for a bundle that extracts to more than `cap` bytes.
fn extracts_past(cap: u64) -> RejectReason {
    RejectReason::ExtractFailed(format!(
        "the bundle extracts to more than {cap} bytes"
    ))
}

/// [`extract_archive`], writing at most `cap` bytes of files.
fn extract_archive_within(
    archive: &Path,
    dest: &Path,
    cap: u64,
) -> Result<(), RejectReason> {
    let name = archive
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        let f = open_archive(archive)?;
        let gz = flate2::read::GzDecoder::new(f);
        return unpack_tar_within(tar::Archive::new(gz), dest, cap, "tar.gz");
    }
    if name.ends_with(".tar.xz") || name.ends_with(".txz") {
        let f = open_archive(archive)?;
        let xz = xz2::read::XzDecoder::new(f);
        return unpack_tar_within(tar::Archive::new(xz), dest, cap, "tar.xz");
    }
    if name.ends_with(".zip") {
        let f = open_archive(archive)?;
        let mut zip = zip::ZipArchive::new(f).map_err(|e| {
            RejectReason::ExtractFailed(format!("zip open: {e}"))
        })?;
        let mut written: u64 = 0;
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i).map_err(|e| {
                RejectReason::ExtractFailed(format!("zip entry {i}: {e}"))
            })?;
            let entry_path = match entry.enclosed_name() {
                Some(p) => p.to_path_buf(),
                None => {
                    return Err(RejectReason::ExtractFailed(format!(
                        "zip entry {i} has invalid path"
                    )))
                }
            };
            let dest_path = dest.join(&entry_path);
            if entry.is_dir() {
                fs::create_dir_all(&dest_path).map_err(|e| {
                    RejectReason::ExtractFailed(format!(
                        "mkdir {}: {e}",
                        dest_path.display()
                    ))
                })?;
            } else {
                if let Some(parent) = dest_path.parent() {
                    fs::create_dir_all(parent).map_err(|e| {
                        RejectReason::ExtractFailed(format!(
                            "mkdir {}: {e}",
                            parent.display()
                        ))
                    })?;
                }
                // Created afresh, never through a path that exists:
                // an entry writes only to its own new file.
                let mut out = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .custom_flags(nix::libc::O_NOFOLLOW)
                    .open(&dest_path)
                    .map_err(|e| {
                        RejectReason::ExtractFailed(format!(
                            "create {}: {e}",
                            dest_path.display()
                        ))
                    })?;
                // Streamed: the size an entry declares is the
                // archive's claim, not a bound to allocate for, so
                // what is written is counted instead, and the copy
                // stops a byte past what the cap leaves.
                let room = cap - written;
                let copied = std::io::copy(
                    &mut (&mut entry).take(room.saturating_add(1)),
                    &mut out,
                )
                .map_err(|e| {
                    RejectReason::ExtractFailed(format!(
                        "extract entry {} to {}: {e}",
                        entry_path.display(),
                        dest_path.display()
                    ))
                })?;
                drop(out);
                if copied > room {
                    return Err(extracts_past(cap));
                }
                written += copied;
                #[cfg(unix)]
                {
                    if let Some(mode) = entry.unix_mode() {
                        use std::os::unix::fs::PermissionsExt;
                        // Permission bits only, as tar unpacking
                        // applies them: setuid, setgid and sticky
                        // are dropped.
                        let _ = fs::set_permissions(
                            &dest_path,
                            fs::Permissions::from_mode(mode & 0o777),
                        );
                    }
                }
            }
        }
        return Ok(());
    }
    Err(RejectReason::UnsupportedExtension)
}

/// Locate the bundle root inside an extraction work
/// directory. Two shapes are accepted:
///
/// 1. `manifest.toml` directly under `work` — the archive
///    unpacked its files at the root.
/// 2. `<work>/<single-subdir>/manifest.toml` — the archive
///    unpacked into a single subdirectory (the common case
///    from `evo-plugin-tool pack`).
fn resolve_bundle_root(work: &Path) -> Result<PathBuf, RejectReason> {
    if work.join("manifest.toml").is_file() {
        return Ok(work.to_path_buf());
    }
    let mut subdirs = Vec::new();
    let entries = fs::read_dir(work).map_err(|e| {
        RejectReason::ExtractFailed(format!(
            "read extracted dir {}: {e}",
            work.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|e| {
            RejectReason::ExtractFailed(format!(
                "read extracted dir entry: {e}"
            ))
        })?;
        let path = entry.path();
        if path.is_dir() {
            subdirs.push(path);
        }
    }
    if subdirs.len() == 1 && subdirs[0].join("manifest.toml").is_file() {
        return Ok(subdirs.remove(0));
    }
    Err(RejectReason::ManifestMissing)
}

/// Unpack `tar` into `dest` as [`tar::Archive::unpack`] does, with
/// directories applied last, refusing before it is written the entry
/// that would take the bundle past `cap` bytes. A tar entry writes
/// exactly the size it gives (a sparse entry its full size), so the
/// count is exact and nothing past the cap reaches the disk.
fn unpack_tar_within<R: std::io::Read>(
    mut tar: tar::Archive<R>,
    dest: &Path,
    cap: u64,
    label: &str,
) -> Result<(), RejectReason> {
    let failed = |e: std::io::Error| {
        RejectReason::ExtractFailed(format!("{label} unpack: {e}"))
    };
    if dest.symlink_metadata().is_err() {
        fs::create_dir_all(dest).map_err(failed)?;
    }
    let dest = dest.canonicalize().unwrap_or_else(|_| dest.to_path_buf());
    // Directories last, so a directory's permissions do not block
    // what is unpacked inside it.
    let mut directories = Vec::new();
    let mut declared: u64 = 0;
    for entry in tar.entries().map_err(failed)? {
        let mut entry = entry.map_err(failed)?;
        declared = declared.saturating_add(entry.size());
        if declared > cap {
            return Err(extracts_past(cap));
        }
        if entry.header().entry_type() == tar::EntryType::Directory {
            directories.push(entry);
        } else {
            entry.unpack_in(&dest).map_err(failed)?;
        }
    }
    directories.sort_by(|a, b| b.path_bytes().cmp(&a.path_bytes()));
    for mut directory in directories {
        directory.unpack_in(&dest).map_err(failed)?;
    }
    Ok(())
}

/// Copy the contents of `src` into `dst` recursively. Both
/// must already exist as directories.
fn copy_dir_contents(src: &Path, dst: &Path) -> std::io::Result<()> {
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let metadata = entry.metadata()?;
        if metadata.is_dir() {
            fs::create_dir_all(&dst_path)?;
            copy_dir_contents(&src_path, &dst_path)?;
        } else if metadata.is_file() {
            fs::copy(&src_path, &dst_path)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = metadata.permissions().mode();
                let _ = fs::set_permissions(
                    &dst_path,
                    fs::Permissions::from_mode(mode),
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_like_archive_recognises_known_extensions() {
        assert!(looks_like_archive(Path::new("foo.tar.gz")));
        assert!(looks_like_archive(Path::new("foo.tgz")));
        assert!(looks_like_archive(Path::new("foo.tar.xz")));
        assert!(looks_like_archive(Path::new("foo.txz")));
        assert!(looks_like_archive(Path::new("foo.zip")));
        assert!(looks_like_archive(Path::new("FOO.TAR.GZ"))); // case-insensitive
        assert!(!looks_like_archive(Path::new("foo.tar")));
        assert!(!looks_like_archive(Path::new("foo")));
        assert!(!looks_like_archive(Path::new("foo.txt")));
    }

    #[test]
    fn scan_stage_dir_skips_subdirectories() {
        let tmp = tempdir(Path::new("/tmp"), "evo-stage-test").unwrap();
        std::fs::write(tmp.join("a.tar.gz"), b"placeholder").unwrap();
        std::fs::create_dir_all(tmp.join("rejected").join("ignored")).unwrap();
        std::fs::write(
            tmp.join("rejected").join("ignored").join("b.tar.gz"),
            b"in-subdir",
        )
        .unwrap();
        let observed = scan_stage_dir(&tmp).unwrap();
        assert_eq!(observed.len(), 1);
        assert!(observed[0].0.ends_with("a.tar.gz"));
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn scan_stage_dir_skips_non_archive_files() {
        let tmp = tempdir(Path::new("/tmp"), "evo-stage-test").unwrap();
        std::fs::write(tmp.join("a.tar.gz"), b"x").unwrap();
        std::fs::write(tmp.join("README.txt"), b"y").unwrap();
        std::fs::write(tmp.join(".incoming.tar.gz.tmp"), b"z").unwrap();
        let observed = scan_stage_dir(&tmp).unwrap();
        assert_eq!(observed.len(), 1);
        assert!(observed[0].0.ends_with("a.tar.gz"));
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn scan_stage_dir_returns_empty_when_dir_missing() {
        let observed =
            scan_stage_dir(Path::new("/tmp/evo-stage-missing-12345-abc"))
                .unwrap();
        assert!(observed.is_empty());
    }

    #[test]
    fn extract_archive_round_trip_tar_gz() {
        // Build a small tar.gz on the fly and confirm the
        // extractor reproduces the layout.
        let work = tempdir(Path::new("/tmp"), "evo-stage-extract").unwrap();
        let archive_path = work.join("bundle.tar.gz");
        let payload = work.join("payload");
        std::fs::create_dir_all(&payload).unwrap();
        std::fs::write(
            payload.join("manifest.toml"),
            b"[plugin]\nname = \"x\"\n",
        )
        .unwrap();
        // Pack it.
        let f = std::fs::File::create(&archive_path).unwrap();
        let gz = flate2::write::GzEncoder::new(f, flate2::Compression::fast());
        let mut tar = tar::Builder::new(gz);
        tar.append_dir_all("bundle", &payload).unwrap();
        let _ = tar.into_inner().unwrap().finish().unwrap();

        let dest = work.join("extracted");
        std::fs::create_dir_all(&dest).unwrap();
        extract_archive(&archive_path, &dest).expect("extract succeeds");
        let manifest = dest.join("bundle").join("manifest.toml");
        assert!(manifest.is_file());
        std::fs::remove_dir_all(&work).unwrap();
    }

    /// A one-entry zip holding `bundle/plugin.bin` (`abc`, stored),
    /// with its central-directory record rewritten as a crafted
    /// archive would carry it: the external attributes set to
    /// `mode` (the zip writer itself keeps only `0o777`), and, when
    /// `declared` is given, an uncompressed size of `declared` in a
    /// zip64 extra field.
    fn crafted_zip(mode: u32, declared: Option<u64>) -> Vec<u8> {
        use std::io::Write;
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .unix_permissions(0o755);
        w.start_file("bundle/plugin.bin", opts).unwrap();
        w.write_all(b"abc").unwrap();
        let mut z = w.finish().unwrap().into_inner();
        let u16_at = |z: &[u8], at: usize| {
            u16::from_le_bytes([z[at], z[at + 1]]) as usize
        };
        let u32_at = |z: &[u8], at: usize| {
            u32::from_le_bytes(z[at..at + 4].try_into().unwrap())
        };
        let eocd = z
            .windows(4)
            .rposition(|s| s == [0x50, 0x4b, 0x05, 0x06])
            .unwrap();
        let cd = u32_at(&z, eocd + 16) as usize;
        assert_eq!(&z[cd..cd + 4], &[0x50, 0x4b, 0x01, 0x02]);
        z[cd + 38..cd + 42].copy_from_slice(&(mode << 16).to_le_bytes());
        if let Some(size) = declared {
            z[cd + 24..cd + 28].copy_from_slice(&u32::MAX.to_le_bytes());
            let name_len = u16_at(&z, cd + 28);
            let extra_len = u16_at(&z, cd + 30);
            let at = cd + 46 + name_len + extra_len;
            let mut field = vec![0x01, 0x00, 0x08, 0x00];
            field.extend_from_slice(&size.to_le_bytes());
            z.splice(at..at, field);
            z[cd + 30..cd + 32]
                .copy_from_slice(&((extra_len + 12) as u16).to_le_bytes());
            let eocd = eocd + 12;
            let cd_size = u32_at(&z, eocd + 12) + 12;
            z[eocd + 12..eocd + 16].copy_from_slice(&cd_size.to_le_bytes());
        }
        z
    }

    #[test]
    fn extract_archive_zip_keeps_only_permission_bits() {
        use std::os::unix::fs::PermissionsExt;
        let work = tempdir(Path::new("/tmp"), "evo-stage-zip-mode").unwrap();
        let archive = work.join("bundle.zip");
        // Regular file, setuid + setgid + sticky, rwxr-xr-x.
        std::fs::write(&archive, crafted_zip(0o107755, None)).unwrap();
        let dest = work.join("dest");
        std::fs::create_dir_all(&dest).unwrap();
        extract_archive(&archive, &dest).expect("extract succeeds");
        let file = dest.join("bundle").join("plugin.bin");
        assert_eq!(std::fs::read(&file).unwrap(), b"abc");
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o755, "extracted mode {mode:o}");
        std::fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn extract_archive_zip_streams_whatever_size_an_entry_declares() {
        // An entry declaring 2^62 bytes: a buffer sized from that
        // claim cannot be allocated, and a failed allocation aborts
        // the process.
        let work = tempdir(Path::new("/tmp"), "evo-stage-zip-size").unwrap();
        let archive = work.join("bundle.zip");
        std::fs::write(&archive, crafted_zip(0o100644, Some(1 << 62))).unwrap();
        let dest = work.join("dest");
        std::fs::create_dir_all(&dest).unwrap();
        extract_archive(&archive, &dest).expect("extract succeeds");
        assert_eq!(
            std::fs::read(dest.join("bundle").join("plugin.bin")).unwrap(),
            b"abc"
        );
        std::fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn extract_archive_rejects_unknown_extension() {
        let work = tempdir(Path::new("/tmp"), "evo-stage-bad").unwrap();
        let archive = work.join("foo.unknown");
        std::fs::write(&archive, b"x").unwrap();
        let dest = work.join("dest");
        std::fs::create_dir_all(&dest).unwrap();
        let err = extract_archive(&archive, &dest).expect_err("must reject");
        assert_eq!(err.slug(), "unsupported-extension");
        std::fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn resolve_bundle_root_finds_root_at_top_level() {
        let work = tempdir(Path::new("/tmp"), "evo-stage-rb1").unwrap();
        std::fs::write(work.join("manifest.toml"), b"x").unwrap();
        let root = resolve_bundle_root(&work).unwrap();
        assert_eq!(root, work);
        std::fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn resolve_bundle_root_finds_root_in_single_subdir() {
        let work = tempdir(Path::new("/tmp"), "evo-stage-rb2").unwrap();
        let inner = work.join("bundle");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(inner.join("manifest.toml"), b"x").unwrap();
        let root = resolve_bundle_root(&work).unwrap();
        assert_eq!(root, inner);
        std::fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn resolve_bundle_root_refuses_when_no_manifest() {
        let work = tempdir(Path::new("/tmp"), "evo-stage-rb3").unwrap();
        std::fs::create_dir_all(work.join("a")).unwrap();
        std::fs::create_dir_all(work.join("b")).unwrap();
        let err = resolve_bundle_root(&work).expect_err("must reject");
        assert_eq!(err.slug(), "manifest-missing");
        std::fs::remove_dir_all(&work).unwrap();
    }

    /// A watcher over `stage` that installs under `data`, with an
    /// engine holding no plugins.
    fn watcher(stage: &Path, data: &Path) -> PluginStageWatcher {
        let engine = AdmissionEngine::new(
            crate::state::StewardState::for_tests(),
            data.to_path_buf(),
            PathBuf::new(),
            None,
            crate::config::PluginsSecurityConfig::default(),
        );
        PluginStageWatcher::new(
            PluginStageConfig {
                stage_dir: stage.to_path_buf(),
                plugin_data_root: data.to_path_buf(),
                runtime_dir: data.join("run"),
                poll_interval: Duration::from_secs(1),
            },
            Arc::new(AsyncMutex::new(engine)),
        )
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = match fs::read_dir(dir) {
            Ok(d) => d
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect(),
            Err(_) => Vec::new(),
        };
        names.sort();
        names
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn extraction_works_outside_the_stage_directory() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempdir(Path::new("/tmp"), "evo-stage-work").unwrap();
        let stage = root.join("stage");
        let data = root.join("data");
        fs::create_dir_all(&stage).unwrap();
        // The archive is a pipe. The watcher makes its work
        // directory, opens the pipe, and then waits reading it
        // until the write end closes, so while the write end is
        // open the work directory exists and can be looked for.
        let archive = stage.join("bundle.tar.gz");
        nix::unistd::mkfifo(&archive, nix::sys::stat::Mode::S_IRWXU).unwrap();
        let w = watcher(&stage, &data);
        let task = {
            let archive = archive.clone();
            tokio::spawn(async move { w.process_archive(&archive).await })
        };
        let writer = {
            let archive = archive.clone();
            tokio::task::spawn_blocking(move || {
                fs::OpenOptions::new().write(true).open(&archive)
            })
            .await
            .unwrap()
            .unwrap()
        };
        let in_stage = names_in(&stage);
        let work_root = data.join(".stage-work");
        let in_work = names_in(&work_root);
        drop(writer);
        task.await.unwrap();

        assert_eq!(
            in_stage,
            vec!["bundle.tar.gz".to_string()],
            "extraction worked inside the stage directory"
        );
        assert_eq!(in_work.len(), 1, "work directories: {in_work:?}");
        let mode = fs::metadata(&work_root).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "work root mode {mode:o}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn extraction_refuses_a_work_directory_inside_the_stage() {
        // Installs under the stage directory put the work
        // directory there too, where the stage's writers reach.
        let root = tempdir(Path::new("/tmp"), "evo-stage-nested").unwrap();
        let stage = root.join("stage");
        let data = stage.join("data");
        fs::create_dir_all(&stage).unwrap();
        let archive = stage.join("bundle.zip");
        fs::write(&archive, crafted_zip(0o100644, None)).unwrap();
        watcher(&stage, &data).process_archive(&archive).await;

        let reason = stage
            .join("rejected")
            .join("internal-error")
            .join("bundle.zip.reason.txt");
        let text = fs::read_to_string(&reason).unwrap_or_default();
        assert!(
            text.contains("inside the stage directory"),
            "reason: {text:?}; stage now holds {:?}",
            names_in(&stage)
        );
        assert!(!data.join(".stage-work").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_rejection_does_not_write_through_a_planted_reason_file() {
        let root = tempdir(Path::new("/tmp"), "evo-stage-rej-file").unwrap();
        let stage = root.join("stage");
        let slug_dir = stage.join("rejected").join("extract-failed");
        fs::create_dir_all(&slug_dir).unwrap();
        let outside = root.join("outside");
        fs::write(&outside, b"original").unwrap();
        let reason = slug_dir.join("bundle.zip.reason.txt");
        std::os::unix::fs::symlink(&outside, &reason).unwrap();
        let archive = stage.join("bundle.zip");
        fs::write(&archive, b"not a zip").unwrap();

        watcher(&stage, &root.join("data"))
            .reject(&archive, RejectReason::ExtractFailed("bad".into()));

        assert_eq!(fs::read(&outside).unwrap(), b"original");
        assert!(fs::symlink_metadata(&reason).unwrap().file_type().is_file());
        assert_eq!(
            fs::read_to_string(&reason).unwrap(),
            "Archive extraction failed: bad"
        );
        assert_eq!(
            fs::read(slug_dir.join("bundle.zip")).unwrap(),
            b"not a zip"
        );
        assert!(!archive.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_rejection_does_not_follow_a_planted_directory() {
        for planted in [vec!["rejected"], vec!["rejected", "extract-failed"]] {
            let root = tempdir(Path::new("/tmp"), "evo-stage-rej-dir").unwrap();
            let stage = root.join("stage");
            fs::create_dir_all(&stage).unwrap();
            let outside = root.join("outside");
            fs::create_dir_all(&outside).unwrap();
            let link = planted.iter().fold(stage.clone(), |p, n| p.join(n));
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            let archive = stage.join("bundle.zip");
            fs::write(&archive, b"not a zip").unwrap();

            watcher(&stage, &root.join("data"))
                .reject(&archive, RejectReason::ExtractFailed("bad".into()));

            assert_eq!(
                names_in(&outside),
                Vec::<String>::new(),
                "planted {planted:?}"
            );
            assert!(archive.is_file(), "planted {planted:?}");
            fs::remove_dir_all(&root).unwrap();
        }
    }

    #[test]
    fn zip_extraction_does_not_write_through_a_planted_symlink() {
        let work = tempdir(Path::new("/tmp"), "evo-stage-zip-link").unwrap();
        let archive = work.join("bundle.zip");
        fs::write(&archive, crafted_zip(0o100644, None)).unwrap();
        let outside = work.join("outside");
        fs::write(&outside, b"original").unwrap();
        let dest = work.join("dest");
        fs::create_dir_all(dest.join("bundle")).unwrap();
        std::os::unix::fs::symlink(&outside, dest.join("bundle/plugin.bin"))
            .unwrap();

        let err = extract_archive(&archive, &dest).expect_err("must refuse");
        assert_eq!(err.slug(), "extract-failed");
        assert_eq!(fs::read(&outside).unwrap(), b"original");
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn extraction_does_not_open_an_archive_through_a_symlink() {
        let work = tempdir(Path::new("/tmp"), "evo-stage-src-link").unwrap();
        let real = work.join("elsewhere.zip");
        fs::write(&real, crafted_zip(0o100644, None)).unwrap();
        let archive = work.join("bundle.zip");
        std::os::unix::fs::symlink(&real, &archive).unwrap();
        let dest = work.join("dest");
        fs::create_dir_all(&dest).unwrap();

        let err = extract_archive(&archive, &dest).expect_err("must refuse");
        assert_eq!(err.slug(), "extract-failed");
        assert_eq!(names_in(&dest), Vec::<String>::new());
        fs::remove_dir_all(&work).unwrap();
    }
    #[test]
    fn staging_writes_only_a_file_name_in_the_stage_directory() {
        let root = tempdir(Path::new("/tmp"), "evo-stage-name").unwrap();
        let stage = root.join("stage");
        fs::create_dir_all(&stage).unwrap();
        let outside = root.join("outside");
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, stage.join("a")).unwrap();

        for name in ["a/b.tar.gz", "", ".", ".."] {
            let err =
                write_staged_file(&stage, name, b"x").expect_err("must refuse");
            assert_eq!(
                err.kind(),
                std::io::ErrorKind::InvalidInput,
                "{name:?}"
            );
        }
        assert_eq!(names_in(&outside), Vec::<String>::new());

        let staged = write_staged_file(&stage, "b.tar.gz", b"x").unwrap();
        assert_eq!(staged, stage.join("b.tar.gz"));
        assert_eq!(fs::read(&staged).unwrap(), b"x");
        fs::remove_dir_all(&root).unwrap();
    }

    /// A tar.gz holding `bundle/<name>` files of zeros, of the given
    /// sizes.
    fn tar_gz_of(files: &[(&str, u64)]) -> Vec<u8> {
        use std::io::Read;
        let gz = flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        );
        let mut tar = tar::Builder::new(gz);
        for (name, size) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(*size);
            header.set_mode(0o644);
            tar.append_data(
                &mut header,
                format!("bundle/{name}"),
                std::io::repeat(0).take(*size),
            )
            .unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    /// A zip holding deflated `bundle/<name>` files of zeros, of the
    /// given sizes.
    fn zip_of(files: &[(&str, u64)]) -> Vec<u8> {
        use std::io::Write;
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, size) in files {
            w.start_file(format!("bundle/{name}"), opts).unwrap();
            w.write_all(&vec![0u8; *size as usize]).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    /// The bytes of every file under `dir`.
    fn bytes_under(dir: &Path) -> u64 {
        let mut total = 0;
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                total += bytes_under(&entry.path());
            } else if kind.is_file() {
                total += entry.metadata().unwrap().len();
            }
        }
        total
    }

    #[test]
    fn a_tar_bundle_past_the_cap_is_refused_before_it_is_written() {
        use std::io::Write;
        let work = tempdir(Path::new("/tmp"), "evo-stage-tar-cap").unwrap();
        let archive = work.join("bundle.tar.gz");
        // One entry whose header gives a byte more than the stage
        // takes (256 MiB), followed by little data: refused from
        // its header, before anything is read or written.
        let mut header = tar::Header::new_gnu();
        header.set_path("bundle/plugin.bin").unwrap();
        header.set_size(256 * 1024 * 1024 + 1);
        header.set_mode(0o644);
        header.set_cksum();
        let mut gz = flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        );
        gz.write_all(header.as_bytes()).unwrap();
        gz.write_all(&[0u8; 1024]).unwrap();
        fs::write(&archive, gz.finish().unwrap()).unwrap();
        let dest = work.join("dest");
        fs::create_dir_all(&dest).unwrap();

        let err = extract_archive(&archive, &dest).expect_err("must refuse");
        assert_eq!(err.slug(), "extract-failed");
        assert!(
            err.message().contains("more than 268435456 bytes"),
            "{}",
            err.message()
        );
        assert_eq!(bytes_under(&dest), 0);
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn zip_extraction_stops_at_the_byte_cap() {
        const CAP: u64 = 1024 * 1024;
        // Two entries that pass the cap together, and one that
        // passes it alone; deflated zeros, so each archive is small.
        for files in [
            vec![("a", 600 * 1024), ("b", 600 * 1024)],
            vec![("a", 2 * CAP)],
        ] {
            let work = tempdir(Path::new("/tmp"), "evo-stage-zip-cap").unwrap();
            let archive = work.join("bundle.zip");
            fs::write(&archive, zip_of(&files)).unwrap();
            let dest = work.join("dest");
            fs::create_dir_all(&dest).unwrap();

            let err = extract_archive_within(&archive, &dest, CAP)
                .expect_err("must refuse");
            assert!(
                err.message().contains("more than 1048576 bytes"),
                "{}",
                err.message()
            );
            let written = bytes_under(&dest);
            assert!(written <= CAP + 1, "{files:?}: {written} bytes written");
            fs::remove_dir_all(&work).unwrap();
        }
    }

    #[test]
    fn tar_extraction_counts_every_entry_against_the_cap() {
        const CAP: u64 = 1024 * 1024;
        let work = tempdir(Path::new("/tmp"), "evo-stage-tar-count").unwrap();
        let archive = work.join("bundle.tar.gz");
        let files = [("a", 400 * 1024), ("b", 400 * 1024), ("c", 400 * 1024)];
        fs::write(&archive, tar_gz_of(&files)).unwrap();
        let dest = work.join("dest");
        fs::create_dir_all(&dest).unwrap();

        let err = extract_archive_within(&archive, &dest, CAP)
            .expect_err("must refuse");
        assert!(
            err.message().contains("more than 1048576 bytes"),
            "{}",
            err.message()
        );
        assert!(!dest.join("bundle/c").exists());
        assert_eq!(bytes_under(&dest), 800 * 1024);
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn extraction_up_to_the_cap_succeeds() {
        const CAP: u64 = 1024 * 1024;
        let files = [("a", CAP / 2), ("b", CAP / 2)];
        for (name, bytes) in [
            ("bundle.zip", zip_of(&files)),
            ("bundle.tar.gz", tar_gz_of(&files)),
        ] {
            let work = tempdir(Path::new("/tmp"), "evo-stage-at-cap").unwrap();
            let archive = work.join(name);
            fs::write(&archive, bytes).unwrap();
            let dest = work.join("dest");
            fs::create_dir_all(&dest).unwrap();

            extract_archive_within(&archive, &dest, CAP).expect(name);
            assert_eq!(bytes_under(&dest), CAP, "{name}");
            fs::remove_dir_all(&work).unwrap();
        }
    }
    #[test]
    fn a_read_only_directory_ahead_of_its_files_still_unpacks() {
        use std::os::unix::fs::PermissionsExt;
        // Directories are applied last, as tar's own unpack does: a
        // directory listed before its files, without write
        // permission, would otherwise refuse them.
        let work = tempdir(Path::new("/tmp"), "evo-stage-ro-dir").unwrap();
        let archive = work.join("bundle.tar.gz");
        let gz = flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        );
        let mut tar = tar::Builder::new(gz);
        let mut dir = tar::Header::new_gnu();
        dir.set_entry_type(tar::EntryType::Directory);
        dir.set_mode(0o555);
        dir.set_size(0);
        tar.append_data(&mut dir, "bundle/ro", std::io::empty())
            .unwrap();
        let mut file = tar::Header::new_gnu();
        file.set_mode(0o644);
        file.set_size(3);
        tar.append_data(&mut file, "bundle/ro/f", &b"abc"[..])
            .unwrap();
        fs::write(&archive, tar.into_inner().unwrap().finish().unwrap())
            .unwrap();
        let dest = work.join("dest");
        fs::create_dir_all(&dest).unwrap();

        let result = extract_archive(&archive, &dest);
        let content = fs::read(dest.join("bundle/ro/f"));
        let _ = fs::set_permissions(
            dest.join("bundle/ro"),
            fs::Permissions::from_mode(0o755),
        );
        fs::remove_dir_all(&work).unwrap();
        result.expect("unpacks");
        assert_eq!(content.unwrap(), b"abc");
    }
}
