//! `.mumble_plugin` bundles and plain-library installation.
//!
//! # Contract (plan §1.6)
//!
//! * [`parse_manifest`] parses `manifest.xml` with `roxmltree`:
//!   `<bundle version="1.0.0">` → `<assets>` → `<plugin os=".." arch="..">path</plugin>`
//!   entries (Mumble rules; unknown root elements ignored) plus the optional
//!   root `<swimble abi="1">` block: `<component id os arch sha256 href?>path</component>`,
//!   `<permission>name</permission>` (capability names), `<service min="N">name</service>`
//!   and `<update url=".."/>`. Paths are relative, must not escape the bundle
//!   (`..`, absolute) → [`HostError::InvalidArgument`].
//! * [`select_library`] picks `os="macos"` (or `"linux"` on Linux) with arch
//!   order universal → native → x86_64.
//! * [`install`] accepts a `.mumble_plugin` (zip, `deflate`) or a plain
//!   `.dylib`/`.so`; extracts/copies to
//!   `<plugins_dir>/<slug>/<version>/`, verifies every `<swimble>` component
//!   sha256 (mismatch → error, nothing installed), runs a validation load
//!   (`loader::probe`, no `mumble_init`) and returns a [`PluginRecord`]
//!   (disabled, untrusted) for the caller to store. The record carries
//!   everything the trust dialog needs before the first enable: `lib_sha256`,
//!   `name`/`version`/`author`/`description` (from the probe),
//!   `requested_caps` (`<permission>`), `services`, `update_url` and
//!   `install_dir` (the bundle root, reported as `swimble.core` `bundle_dir`). Zip entries are size
//!   capped (256 MiB total) and path-sanitised.
//! * [`scan_mumble_plugin_dirs`] lists libraries in Mumble's own plugin
//!   folders (read-only, non-recursive) for "Found in Mumble".
//!
//! # Details
//!
//! * `<bundle version>` must be `1.0.0` (as Mumble requires). Arch names
//!   accept the usual synonyms (`x64`/`amd64` = `x86_64`, `aarch64` = `arm64`,
//!   `i386`/`i686` = `x86`); `os` and `arch` compare case-insensitively.
//! * A zip without `manifest.xml` is accepted when it contains exactly one
//!   library for this platform (by extension).
//! * Every regular file of the zip is extracted (resources included); entries
//!   with unsafe names (`..`, absolute, drive letters, backslash escapes) or
//!   symlinks reject the whole bundle. Limits: 256 MiB uncompressed in total
//!   (counted while inflating, never trusted from the headers), 10 000
//!   entries, 1 MiB `manifest.xml`.
//! * Components of the `<swimble abi="1">` block are verified when present in
//!   the zip, whatever their platform. A component for this platform
//!   (`os` = this OS or `any`, `arch` = native/`universal`/`any`) that is
//!   missing is an error unless it has an `href` (downloaded on demand by its
//!   plugin; not fetched here). A block with an unknown `abi` is ignored.
//! * Extraction goes to `<plugins_dir>/.staging-*`; the validation load runs
//!   there, then the directory is renamed to `<slug>/<version>/` (same
//!   filesystem; the dynamic linkers identify the already-loaded image by
//!   inode, so the later enable maps nothing twice). An existing directory
//!   for the same slug/version is replaced only after the new one validated;
//!   if that version is currently loaded, enabling it again reports
//!   "restart Swimble" (see `loader::open`).
//! * The slug comes from `<name>` (else the library's file stem, then the
//!   probed name), lower-cased to `[a-z0-9-]`; the version from `<version>`
//!   (else the probed `mumble_getVersion`, else `0.0.0`), restricted to
//!   `[A-Za-z0-9._+-]`. The record's `version` uses the same precedence.
//! * Each install directory holds a `.swimble-owner` file with the plugin's
//!   identity (a bundle's raw `<name>`, else the library's relative path plus
//!   its probed name). The slug is lossy, so an install only replaces
//!   directories owned by the same identity; when `<slug>/` holds another
//!   plugin's (or an unidentified) install, `<slug>-2`, `<slug>-3`, … is used.

use super::mumble_ffi::{MumbleVersion, MUMBLE_VERSION_UNKNOWN};
use super::records::{self, PluginRecord};
use super::HostError;
use std::path::{Path, PathBuf};

/// One `<assets><plugin>` entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestPlugin {
    pub os: String,
    pub arch: String,
    pub path: String,
}

/// One `<swimble><component>` entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestComponent {
    pub id: String,
    pub os: String,
    pub arch: String,
    pub sha256: String,
    pub path: String,
    /// Optional on-demand download URL.
    pub href: Option<String>,
}

/// The optional `<swimble abi="1">` block.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SwimbleBlock {
    pub abi: u32,
    pub components: Vec<ManifestComponent>,
    pub permissions: Vec<String>,
    /// `(service name, minimum version)`.
    pub services: Vec<(String, u32)>,
    pub update_url: Option<String>,
}

/// A parsed `manifest.xml`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    pub bundle_version: String,
    pub name: Option<String>,
    pub version: Option<String>,
    pub plugins: Vec<ManifestPlugin>,
    pub swimble: Option<SwimbleBlock>,
}

/// Outcome of [`install`].
#[derive(Clone, Debug)]
pub struct Installed {
    /// New record (disabled, untrusted, hash filled in).
    pub record: PluginRecord,
    /// Directory the bundle was extracted to.
    pub dir: PathBuf,
    pub manifest: Option<Manifest>,
}

/// Largest accepted `manifest.xml`.
pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
/// Total uncompressed size cap for a bundle.
pub const MAX_BUNDLE_BYTES: u64 = 256 * 1024 * 1024;
/// Entry count cap for a bundle.
pub const MAX_BUNDLE_ENTRIES: usize = 10_000;
/// Manifest format version Mumble accepts.
pub const BUNDLE_FORMAT_VERSION: &str = "1.0.0";
/// `<swimble abi>` this host understands.
pub const SWIMBLE_MANIFEST_ABI: u32 = 1;

fn invalid(msg: impl Into<String>) -> HostError {
    HostError::InvalidArgument(msg.into())
}

fn io_err(path: &Path, e: impl std::fmt::Display) -> HostError {
    HostError::Io(format!("{}: {e}", path.display()))
}

/// Validate a bundle-relative path: non-empty, relative, no `..`, no
/// absolute/drive/UNC forms, no NUL. `\` counts as a separator. Returns the
/// normalised `/`-separated form (without `.` components).
pub fn sanitize_rel_path(raw: &str) -> Result<String, HostError> {
    let bad = || invalid(format!("unsafe path in bundle: {raw:?}"));
    if raw.is_empty() || raw.contains('\0') {
        return Err(bad());
    }
    let unified = raw.replace('\\', "/");
    if unified.starts_with('/') {
        return Err(bad());
    }
    let bytes = unified.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' {
        return Err(bad()); // C:foo, C:/foo
    }
    let mut parts = Vec::new();
    for part in unified.split('/') {
        match part {
            "" | "." => {}
            ".." => return Err(bad()),
            p => parts.push(p),
        }
    }
    if parts.is_empty() {
        return Err(bad());
    }
    Ok(parts.join("/"))
}

fn child_text(node: roxmltree::Node<'_, '_>) -> String {
    node.children()
        .filter(|c| c.is_text())
        .filter_map(|c| c.text())
        .collect::<String>()
        .trim()
        .to_string()
}

fn elements<'a, 'i>(
    node: roxmltree::Node<'a, 'i>,
    name: &'static str,
) -> impl Iterator<Item = roxmltree::Node<'a, 'i>> {
    node.children()
        .filter(move |c| c.is_element() && c.tag_name().name() == name)
}

fn required_attr(node: roxmltree::Node<'_, '_>, attr: &str) -> Result<String, HostError> {
    match node.attribute(attr).map(str::trim) {
        Some(v) if !v.is_empty() => Ok(v.to_string()),
        _ => Err(invalid(format!(
            "manifest.xml: <{}> lacks the {attr} attribute",
            node.tag_name().name()
        ))),
    }
}

fn parse_swimble_block(node: roxmltree::Node<'_, '_>) -> Result<SwimbleBlock, HostError> {
    let abi = required_attr(node, "abi")?;
    let abi: u32 = abi
        .parse()
        .map_err(|_| invalid(format!("manifest.xml: invalid <swimble abi=\"{abi}\">")))?;
    let mut block = SwimbleBlock {
        abi,
        ..Default::default()
    };
    for c in node.children().filter(|c| c.is_element()) {
        match c.tag_name().name() {
            "component" => {
                let id = required_attr(c, "id")?;
                let sha256 = required_attr(c, "sha256")?.to_ascii_lowercase();
                if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(invalid(format!(
                        "manifest.xml: component {id:?} has an invalid sha256"
                    )));
                }
                if block.components.iter().any(|x| x.id == id) {
                    return Err(invalid(format!("manifest.xml: duplicate component {id:?}")));
                }
                let href = c
                    .attribute("href")
                    .map(str::trim)
                    .filter(|h| !h.is_empty())
                    .map(str::to_string);
                if let Some(h) = &href {
                    if !(h.starts_with("https://") || h.starts_with("http://")) {
                        return Err(invalid(format!(
                            "manifest.xml: component {id:?} href must be an http(s) URL"
                        )));
                    }
                }
                block.components.push(ManifestComponent {
                    os: c
                        .attribute("os")
                        .unwrap_or("any")
                        .trim()
                        .to_ascii_lowercase(),
                    arch: c
                        .attribute("arch")
                        .unwrap_or("any")
                        .trim()
                        .to_ascii_lowercase(),
                    sha256,
                    path: sanitize_rel_path(&child_text(c))?,
                    href,
                    id,
                });
            }
            "permission" => {
                let name = child_text(c);
                if name.is_empty() {
                    return Err(invalid("manifest.xml: empty <permission>"));
                }
                if !block.permissions.contains(&name) {
                    block.permissions.push(name);
                }
            }
            "service" => {
                let name = child_text(c);
                if name.is_empty() {
                    return Err(invalid("manifest.xml: empty <service>"));
                }
                let min = match c.attribute("min").map(str::trim) {
                    None | Some("") => 1,
                    Some(m) => m.parse().map_err(|_| {
                        invalid(format!(
                            "manifest.xml: invalid min=\"{m}\" for service {name}"
                        ))
                    })?,
                };
                block.services.push((name, min));
            }
            "update" => {
                if let Some(url) = c.attribute("url").map(str::trim).filter(|u| !u.is_empty()) {
                    block.update_url = Some(url.to_string());
                }
            }
            _ => {} // Unknown elements are ignored (forward compatibility).
        }
    }
    Ok(block)
}

/// Parse `manifest.xml` (see module docs).
pub fn parse_manifest(xml: &str) -> Result<Manifest, HostError> {
    if xml.len() > MAX_MANIFEST_BYTES {
        return Err(invalid("manifest.xml is too large"));
    }
    let doc = roxmltree::Document::parse(xml).map_err(|e| invalid(format!("manifest.xml: {e}")))?;
    let root = doc.root_element();
    if root.tag_name().name() != "bundle" {
        return Err(invalid(format!(
            "manifest.xml: root element is <{}>, expected <bundle>",
            root.tag_name().name()
        )));
    }
    let version = required_attr(root, "version")?;
    if version != BUNDLE_FORMAT_VERSION {
        return Err(invalid(format!(
            "manifest.xml: unsupported bundle version {version:?}"
        )));
    }
    let mut m = Manifest {
        bundle_version: version,
        ..Default::default()
    };
    for assets in elements(root, "assets") {
        for p in elements(assets, "plugin") {
            m.plugins.push(ManifestPlugin {
                os: required_attr(p, "os")?.to_ascii_lowercase(),
                arch: required_attr(p, "arch")?.to_ascii_lowercase(),
                path: sanitize_rel_path(&child_text(p))?,
            });
        }
    }
    m.name = elements(root, "name")
        .next()
        .map(child_text)
        .filter(|s| !s.is_empty());
    m.version = elements(root, "version")
        .next()
        .map(child_text)
        .filter(|s| !s.is_empty());
    if let Some(node) = elements(root, "swimble").next() {
        m.swimble = Some(parse_swimble_block(node)?);
    }
    Ok(m)
}

/// Canonical arch name for manifest comparisons.
pub fn normalize_arch(arch: &str) -> String {
    let a = arch.trim().to_ascii_lowercase();
    match a.as_str() {
        "x64" | "amd64" | "x86_64" | "x86-64" => "x86_64".into(),
        "arm64" | "aarch64" => "arm64".into(),
        "x86" | "i386" | "i686" | "ia32" => "x86".into(),
        _ => a,
    }
}

/// Manifest `os` value of the running platform.
pub fn native_os() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

/// Manifest `arch` value of the running process.
pub fn native_arch() -> &'static str {
    super::loader::Arch::native().short_name()
}

/// Pick the library entry for `os`/`native_arch` (order: universal → native
/// → x86_64; the x86_64 fallback then fails with loader's clear Intel-only
/// error on arm64 instead of "no library").
pub fn select_library<'a>(
    manifest: &'a Manifest,
    os: &str,
    native_arch: &str,
) -> Option<&'a ManifestPlugin> {
    let os = os.to_ascii_lowercase();
    let native = normalize_arch(native_arch);
    let for_os = || manifest.plugins.iter().filter(|p| p.os == os);
    ["universal", native.as_str(), "x86_64"]
        .iter()
        .find_map(|want| for_os().find(|p| normalize_arch(&p.arch) == *want))
}

fn component_for_platform(c: &ManifestComponent, os: &str, arch: &str) -> bool {
    let os_ok = c.os == "any" || c.os.is_empty() || c.os == os;
    let a = normalize_arch(&c.arch);
    let arch_ok = a == "any" || a.is_empty() || a == "universal" || a == normalize_arch(arch);
    os_ok && arch_ok
}

/// Lower-case `[a-z0-9-]` slug; `None` if nothing usable remains.
fn slugify(s: &str) -> Option<String> {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-');
    let out: String = out.chars().take(64).collect();
    let out = out.trim_end_matches('-').to_string();
    (!out.is_empty()).then_some(out)
}

/// Directory-safe version; `None` if nothing usable remains.
fn sanitize_version(v: &str) -> Option<String> {
    let out: String = v
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
        .take(64)
        .collect();
    let out = out.trim_matches('.').to_string();
    (!out.is_empty()).then_some(out)
}

fn is_library_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if cfg!(target_os = "macos") {
        lower.ends_with(".dylib") || lower.ends_with(".so") || lower.ends_with(".bundle")
    } else {
        lower.ends_with(".so") || lower.contains(".so.")
    }
}

fn is_zip(path: &Path) -> Result<bool, HostError> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).map_err(|e| io_err(path, e))?;
    let mut magic = [0u8; 4];
    let n = f.read(&mut magic).map_err(|e| io_err(path, e))?;
    Ok(n == 4 && (&magic == b"PK\x03\x04" || &magic == b"PK\x05\x06"))
}

/// Extract every regular file of `zip_path` into `dest` with zip-slip and
/// size protection. Returns the relative paths written.
fn extract_zip(zip_path: &Path, dest: &Path, max_bytes: u64) -> Result<Vec<String>, HostError> {
    use std::io::{Read, Write};
    let file = std::fs::File::open(zip_path).map_err(|e| io_err(zip_path, e))?;
    let mut archive = zip::ZipArchive::new(std::io::BufReader::new(file))
        .map_err(|e| invalid(format!("{}: not a valid bundle: {e}", zip_path.display())))?;
    if archive.len() > MAX_BUNDLE_ENTRIES {
        return Err(HostError::TooLarge);
    }
    let mut budget = max_bytes;
    let mut written = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| invalid(format!("bundle entry {i}: {e}")))?;
        let raw = entry
            .name()
            .map_err(|e| invalid(format!("bundle entry {i}: {e}")))?
            .into_owned();
        if entry.is_symlink() {
            return Err(invalid(format!("bundle contains a symlink: {raw:?}")));
        }
        // Both checks: zip's own enclosed_name and our stricter rules.
        if entry.enclosed_name().is_none() {
            return Err(invalid(format!("unsafe path in bundle: {raw:?}")));
        }
        if entry.is_dir() {
            if raw.trim_matches(|c| c == '/' || c == '\\').is_empty() {
                continue;
            }
            let rel = sanitize_rel_path(&raw)?;
            std::fs::create_dir_all(dest.join(&rel)).map_err(|e| io_err(dest, e))?;
            continue;
        }
        let rel = sanitize_rel_path(&raw)?;
        let target = dest.join(&rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| io_err(parent, e))?;
        }
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&target)
            .map_err(|e| io_err(&target, e))?;
        let mut limited = (&mut entry).take(budget + 1);
        let mut buf = vec![0u8; 64 * 1024];
        let mut n_total: u64 = 0;
        loop {
            let n = limited
                .read(&mut buf)
                .map_err(|e| invalid(format!("bundle entry {raw:?}: {e}")))?;
            if n == 0 {
                break;
            }
            n_total += n as u64;
            if n_total > budget {
                return Err(HostError::TooLarge);
            }
            out.write_all(&buf[..n]).map_err(|e| io_err(&target, e))?;
        }
        budget -= n_total;
        if !written.contains(&rel) {
            written.push(rel);
        }
    }
    Ok(written)
}

/// Rename `staging` to `final_dir`, replacing an existing directory only once
/// the rename can happen (the old one is restored on failure).
fn commit_dir(staging: &Path, final_dir: &Path, plugins_dir: &Path) -> Result<(), HostError> {
    let parent = final_dir.parent().unwrap_or(plugins_dir);
    std::fs::create_dir_all(parent).map_err(|e| io_err(parent, e))?;
    let backup = if final_dir.exists() {
        let b = tempfile::Builder::new()
            .prefix(".old-")
            .tempdir_in(plugins_dir)
            .map_err(|e| io_err(plugins_dir, e))?
            .keep();
        std::fs::remove_dir(&b).map_err(|e| io_err(&b, e))?;
        std::fs::rename(final_dir, &b).map_err(|e| io_err(final_dir, e))?;
        Some(b)
    } else {
        None
    };
    if let Err(e) = std::fs::rename(staging, final_dir) {
        if let Some(b) = &backup {
            let _ = std::fs::rename(b, final_dir);
        }
        return Err(io_err(final_dir, e));
    }
    if let Some(b) = backup {
        // Files of a loaded library stay mapped after removal.
        let _ = std::fs::remove_dir_all(b);
    }
    Ok(())
}

/// File in every installed `<slug>/<version>/` naming the plugin that owns it.
/// Marker file naming the plugin that owns an install directory.
pub const OWNER_FILE: &str = ".swimble-owner";

/// Identity of an install: a bundle's raw manifest `<name>`, else the library's
/// relative path plus the probed name. Two installs with the same identity are
/// the same plugin (a reinstall/update may replace the other's directory).
fn owner_identity(manifest_name: Option<&str>, lib_rel: &str, probed_name: &str) -> String {
    match manifest_name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => format!("bundle-name:{n}\n"),
        None => format!("lib:{lib_rel}\nname:{probed_name}\n"),
    }
}

/// Whether the existing install in `dir` belongs to the plugin `identity`.
/// Directories without an owner file (or unreadable ones) never match unless
/// they are empty, so an unknown directory is never deleted.
fn dir_owned_by(dir: &Path, identity: &str) -> bool {
    match std::fs::read_to_string(dir.join(OWNER_FILE)) {
        Ok(s) => s == identity,
        Err(_) => std::fs::read_dir(dir)
            .map(|mut rd| rd.next().is_none())
            .unwrap_or(false),
    }
}

/// Whether `<plugins_dir>/<slug>/` is free for, or already owned by, the
/// plugin `identity`: every version directory in it must belong to it.
fn slug_available(plugins_dir: &Path, slug: &str, identity: &str) -> bool {
    let slug_dir = plugins_dir.join(slug);
    let rd = match std::fs::read_dir(&slug_dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
        Err(_) => return false,
    };
    if !slug_dir.is_dir() {
        return false;
    }
    rd.filter_map(Result::ok)
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .all(|e| e.path().is_dir() && dir_owned_by(&e.path(), identity))
}

/// First of `slug`, `slug-2`, `slug-3`, … that is free or owned by `identity`.
fn unique_slug(plugins_dir: &Path, slug: &str, identity: &str) -> Result<String, HostError> {
    if slug_available(plugins_dir, slug, identity) {
        return Ok(slug.to_string());
    }
    for n in 2..10_000u32 {
        let candidate = format!("{slug}-{n}");
        if slug_available(plugins_dir, &candidate, identity) {
            return Ok(candidate);
        }
    }
    Err(invalid(format!("no free install directory for {slug:?}")))
}

fn version_string(v: MumbleVersion) -> String {
    format!("{}.{}.{}", v.major, v.minor, v.patch)
}

/// A bundle or plain library extracted and validated by [`stage`] but not
/// yet moved into place. Dropping it deletes the staging directory, so a
/// rejected install leaves nothing behind.
#[derive(Debug)]
pub struct Staged {
    staging: tempfile::TempDir,
    manifest: Option<Manifest>,
    lib_rel: String,
    info: super::loader::ProbeInfo,
    slug: String,
    version: String,
    probed_version: Option<String>,
    bundle: bool,
    final_dir: PathBuf,
    /// Whether the library was validation-loaded ([`stage`]); `false` for
    /// [`stage_update`], which never runs the downloaded code.
    probed: bool,
}

impl Staged {
    /// Version the install is committed under (`<slug>/<version>/`).
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Whether the library was validation-loaded (see [`stage_update`]).
    pub fn probed(&self) -> bool {
        self.probed
    }

    /// `<plugins_dir>/<slug>/<version>/` the files will be committed to.
    pub fn final_dir(&self) -> &Path {
        &self.final_dir
    }

    /// `<plugins_dir>/<slug>/` (the install folder shared by all versions).
    pub fn slug_dir(&self) -> Option<&Path> {
        self.final_dir.parent()
    }

    /// Library path after [`commit`].
    pub fn lib_path(&self) -> PathBuf {
        self.final_dir.join(&self.lib_rel)
    }

    /// Record key the committed install will get.
    pub fn record_key(&self) -> String {
        records::plugin_key_for_path(&self.lib_path())
    }

    /// Name the plugin reports (probed), else the manifest `<name>`.
    pub fn display_name(&self) -> Option<String> {
        Some(self.info.name.clone())
            .filter(|n| !n.is_empty())
            .or_else(|| self.manifest.as_ref().and_then(|m| m.name.clone()))
    }
}

/// Install a bundle or plain library into `plugins_dir` (see module docs):
/// [`stage`] then [`commit`].
pub fn install(source: &Path, plugins_dir: &Path) -> Result<Installed, HostError> {
    commit(stage(source, plugins_dir)?)
}

/// Extract (or copy), verify and validation-load `source` in a staging
/// directory inside `plugins_dir`, and pick its `<slug>/<version>/`
/// destination. Nothing outside the staging directory is changed.
pub fn stage(source: &Path, plugins_dir: &Path) -> Result<Staged, HostError> {
    stage_inner(source, plugins_dir, true)
}

/// Like [`stage`], for a downloaded plugin update: the library is **not**
/// loaded (its code must not run before the user trusts the new hash), so
/// only `.mumble_plugin` bundles whose manifest names the plugin
/// (`<name>`) and its `<version>` are accepted; the identity and the
/// `<slug>/<version>/` destination come from the manifest alone. Mach-O
/// architectures are still checked (headers only).
pub fn stage_update(source: &Path, plugins_dir: &Path) -> Result<Staged, HostError> {
    stage_inner(source, plugins_dir, false)
}

fn stage_inner(source: &Path, plugins_dir: &Path, probe: bool) -> Result<Staged, HostError> {
    let meta = std::fs::metadata(source).map_err(|e| io_err(source, e))?;
    if !meta.is_file() {
        return Err(invalid(format!("{} is not a file", source.display())));
    }
    std::fs::create_dir_all(plugins_dir).map_err(|e| io_err(plugins_dir, e))?;
    let staging = tempfile::Builder::new()
        .prefix(".staging-")
        .tempdir_in(plugins_dir)
        .map_err(|e| io_err(plugins_dir, e))?;
    let os = native_os();
    let arch = native_arch();

    let bundle = is_zip(source)?;
    if !probe && !bundle {
        return Err(invalid(
            "plugin updates must be .mumble_plugin bundles (a plain library cannot be checked without loading it)",
        ));
    }
    let (manifest, lib_rel) = if bundle {
        let files = extract_zip(source, staging.path(), MAX_BUNDLE_BYTES)?;
        let manifest_path = staging.path().join("manifest.xml");
        if manifest_path.is_file() {
            let len = std::fs::metadata(&manifest_path)
                .map_err(|e| io_err(&manifest_path, e))?
                .len();
            if len > MAX_MANIFEST_BYTES as u64 {
                return Err(invalid("manifest.xml is too large"));
            }
            let xml = std::fs::read_to_string(&manifest_path)
                .map_err(|e| invalid(format!("manifest.xml: {e}")))?;
            let manifest = parse_manifest(&xml)?;
            let entry = select_library(&manifest, os, arch).ok_or_else(|| {
                let available: Vec<String> = manifest
                    .plugins
                    .iter()
                    .map(|p| format!("{}/{}", p.os, p.arch))
                    .collect();
                HostError::NotFound(format!(
                    "the bundle has no plugin library for {os}/{arch} (it has: {})",
                    if available.is_empty() {
                        "none".to_string()
                    } else {
                        available.join(", ")
                    }
                ))
            })?;
            let rel = entry.path.clone();
            if !staging.path().join(&rel).is_file() {
                return Err(invalid(format!(
                    "manifest.xml names {rel:?}, which is not in the bundle"
                )));
            }
            if let Some(block) = &manifest.swimble {
                if block.abi == SWIMBLE_MANIFEST_ABI {
                    verify_components(block, staging.path(), os, arch)?;
                } else {
                    eprintln!(
                        "[plugins] ignoring <swimble abi=\"{}\"> block (this host speaks abi {SWIMBLE_MANIFEST_ABI})",
                        block.abi
                    );
                }
            }
            (Some(manifest), rel)
        } else {
            let libs: Vec<&String> = files.iter().filter(|f| is_library_name(f)).collect();
            match libs.as_slice() {
                [one] => (None, (*one).clone()),
                [] => return Err(invalid("bundle has no manifest.xml and no plugin library")),
                _ => {
                    return Err(invalid(
                        "bundle has no manifest.xml and more than one library",
                    ))
                }
            }
        }
    } else {
        // Clear architecture error before copying anything.
        super::loader::check_architecture(source)?;
        let name = source
            .file_name()
            .ok_or_else(|| invalid("library path has no file name"))?
            .to_string_lossy()
            .into_owned();
        let name = sanitize_rel_path(&name)?;
        let dst = staging.path().join(&name);
        std::fs::copy(source, &dst).map_err(|e| io_err(&dst, e))?;
        (None, name)
    };

    let staged_lib = staging.path().join(&lib_rel);
    let info = if probe {
        // Validation load (no mumble_init).
        let (_lib, _syms, info) = super::loader::probe(&staged_lib)?;
        info
    } else {
        let m = manifest.as_ref();
        let name = m
            .and_then(|m| m.name.as_deref())
            .map(str::trim)
            .filter(|n| !n.is_empty());
        let has_version = m
            .and_then(|m| m.version.as_deref())
            .and_then(sanitize_version)
            .is_some();
        let (Some(name), true) = (name, has_version) else {
            return Err(invalid(
                "plugin updates must be bundles whose manifest.xml has a <name> and a <version>",
            ));
        };
        super::loader::check_architecture(&staged_lib)?;
        super::loader::ProbeInfo {
            kind: None,
            name: name.to_string(),
            version: None,
            author: None,
            description: None,
            api_version: None,
            features: 0,
            has_update_check: false,
        }
    };

    let stem = Path::new(&lib_rel)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = stem.strip_prefix("lib").unwrap_or(&stem).to_string();
    let slug = manifest
        .as_ref()
        .and_then(|m| m.name.as_deref())
        .and_then(slugify)
        .or_else(|| slugify(&stem))
        .or_else(|| slugify(&info.name))
        .unwrap_or_else(|| "plugin".into());
    let probed_version = info
        .version
        .filter(|v| *v != MUMBLE_VERSION_UNKNOWN)
        .map(version_string);
    let version = manifest
        .as_ref()
        .and_then(|m| m.version.as_deref())
        .and_then(sanitize_version)
        .or_else(|| probed_version.as_deref().and_then(sanitize_version))
        .unwrap_or_else(|| "0.0.0".into());

    // Never replace another plugin's directory: the slug is lossy (`foo.so`
    // and `libfoo.so`, "My Plugin" and "my_plugin" collide) and libraries
    // without getVersion all land in `0.0.0`.
    let identity = owner_identity(
        manifest.as_ref().and_then(|m| m.name.as_deref()),
        &lib_rel,
        &info.name,
    );
    let slug = unique_slug(plugins_dir, &slug, &identity)?;
    let owner_path = staging.path().join(OWNER_FILE);
    std::fs::write(&owner_path, &identity).map_err(|e| io_err(&owner_path, e))?;

    let final_dir = plugins_dir.join(&slug).join(&version);
    Ok(Staged {
        staging,
        manifest,
        lib_rel,
        info,
        slug,
        version,
        probed_version,
        bundle,
        final_dir,
        probed: probe,
    })
}

/// Move a [`Staged`] install into place (replacing an older copy of the same
/// `<slug>/<version>/`) and build its record.
pub fn commit(staged: Staged) -> Result<Installed, HostError> {
    let Staged {
        staging,
        manifest,
        lib_rel,
        info,
        slug,
        version,
        probed_version,
        bundle,
        final_dir,
        probed: _,
    } = staged;
    let plugins_dir = final_dir
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| invalid("bad install directory"))?
        .to_path_buf();
    let plugins_dir = plugins_dir.as_path();
    let staging_path = staging.keep();
    if let Err(e) = commit_dir(&staging_path, &final_dir, plugins_dir) {
        let _ = std::fs::remove_dir_all(&staging_path);
        return Err(e);
    }
    let lib_path = final_dir.join(&lib_rel);
    let sha = records::sha256_file(&lib_path)?;

    let mut record = PluginRecord::for_path(&lib_path);
    record.lib_sha256 = Some(sha);
    record.name = Some(info.name.clone())
        .filter(|n| !n.is_empty())
        .or_else(|| manifest.as_ref().and_then(|m| m.name.clone()));
    // Same precedence as the directory/bundle version (manifest first, as
    // Mumble's installer does); `None` rather than the `0.0.0` placeholder.
    record.version = manifest
        .as_ref()
        .and_then(|m| m.version.as_deref())
        .and_then(sanitize_version)
        .or(probed_version);
    record.author = info.author.clone();
    record.description = info.description.clone();
    if bundle {
        record.bundle_slug = Some(slug);
        record.bundle_version = Some(version);
        record.install_dir = Some(final_dir.clone());
    }
    if let Some(block) = manifest.as_ref().and_then(|m| m.swimble.as_ref()) {
        if block.abi == SWIMBLE_MANIFEST_ABI {
            record.requested_caps = block.permissions.clone();
            record.services = block.services.clone();
            record.update_url = block.update_url.clone();
        }
    }
    Ok(Installed {
        record,
        dir: final_dir,
        manifest,
    })
}

/// Verify `<component>` hashes in an extracted bundle (see module docs).
fn verify_components(
    block: &SwimbleBlock,
    root: &Path,
    os: &str,
    arch: &str,
) -> Result<(), HostError> {
    for c in &block.components {
        let path = root.join(&c.path);
        if path.is_file() {
            let actual = records::sha256_file(&path)?;
            if !actual.eq_ignore_ascii_case(&c.sha256) {
                return Err(HostError::Denied(format!(
                    "component {:?} ({}) does not match its sha256 (expected {}, got {actual})",
                    c.id, c.path, c.sha256
                )));
            }
        } else if c.href.is_none() && component_for_platform(c, os, arch) {
            return Err(invalid(format!(
                "component {:?} ({}) is missing from the bundle",
                c.id, c.path
            )));
        }
    }
    Ok(())
}

/// Mumble's own plugin folders on this platform (existing or not).
pub fn mumble_plugin_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    {
        if let Some(h) = &home {
            dirs.push(h.join("Library/Application Support/Mumble/Mumble/Plugins"));
            dirs.push(h.join("Library/Application Support/Mumble/Plugins"));
        }
        dirs.push(PathBuf::from("/Applications/Mumble.app/Contents/Plugins"));
        if let Some(h) = &home {
            dirs.push(h.join("Applications/Mumble.app/Contents/Plugins"));
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let data = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|h| h.join(".local/share")));
        if let Some(d) = data {
            dirs.push(d.join("Mumble/Mumble/Plugins"));
            dirs.push(d.join("Mumble/Plugins"));
        }
        for d in [
            "/usr/lib/mumble",
            "/usr/lib64/mumble",
            "/usr/lib/x86_64-linux-gnu/mumble",
            "/usr/lib/aarch64-linux-gnu/mumble",
            "/usr/local/lib/mumble",
        ] {
            dirs.push(PathBuf::from(d));
        }
    }
    dirs
}

/// Libraries directly inside `dirs` (non-recursive, read-only), deduplicated
/// by canonical path, in directory order then name order.
pub fn scan_dirs(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut found: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .map(|n| is_library_name(&n.to_string_lossy()))
                    .unwrap_or(false)
            })
            .filter(|p| p.is_file())
            .collect();
        found.sort();
        for p in found {
            let canon = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
            if seen.insert(canon) {
                out.push(p);
            }
        }
    }
    out
}

/// Libraries in Mumble's own plugin folders.
pub fn scan_mumble_plugin_dirs() -> Vec<PathBuf> {
    scan_dirs(&mumble_plugin_dirs())
}

/// The `<plugins_dir>/<slug>/<version>/` directory `install` created for
/// `record` (bundle root, or the folder a plain library was copied to), or
/// `None` when the record does not point into `plugins_dir` or the folder
/// carries no owner marker (a library the user added from elsewhere).
pub fn installed_dir(record: &PluginRecord, plugins_dir: &Path) -> Option<PathBuf> {
    let root = std::fs::canonicalize(plugins_dir).ok()?;
    let candidate = match &record.install_dir {
        Some(d) => d.clone(),
        None => record.path.parent()?.to_path_buf(),
    };
    let candidate = std::fs::canonicalize(candidate).ok()?;
    // Exactly <root>/<slug>/<version>.
    let rel = candidate.strip_prefix(&root).ok()?;
    if rel.components().count() != 2 || !candidate.join(OWNER_FILE).is_file() {
        return None;
    }
    Some(candidate)
}

/// Delete the install directory of `record` (see [`installed_dir`]) and its
/// `<slug>/` parent once empty. Libraries outside `plugins_dir` are never
/// touched. Returns the removed directory.
pub fn remove_installed(
    record: &PluginRecord,
    plugins_dir: &Path,
) -> Result<Option<PathBuf>, HostError> {
    let Some(dir) = installed_dir(record, plugins_dir) else {
        return Ok(None);
    };
    std::fs::remove_dir_all(&dir).map_err(|e| io_err(&dir, e))?;
    if let Some(slug_dir) = dir.parent() {
        // Fails (and is ignored) while other versions remain.
        let _ = std::fs::remove_dir(slug_dir);
    }
    Ok(Some(dir))
}

/// Default install root: `<data dir>/Plugins`.
pub fn default_plugins_dir() -> Option<PathBuf> {
    super::records::default_data_dir().map(|d| d.join("Plugins"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::loader::fixtures::{build, LIB_EXT};
    use crate::plugin_host::testing::fake_lock;
    use sha2::{Digest, Sha256};
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    const FULL: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<bundle version="1.0.0">
  <assets>
    <plugin os="windows" arch="x64">plugin.dll</plugin>
    <plugin os="macos" arch="universal">libmvid_plugin.dylib</plugin>
    <plugin os="linux" arch="x64">./lib/libmvid_plugin.so</plugin>
  </assets>
  <name>mvid</name>
  <version>0.9.1</version>
  <future-mumble-thing a="b"/>
  <swimble abi="1">
    <component id="engine" os="macos" arch="universal" sha256="ABCDEF0123456789abcdef0123456789ABCDEF0123456789abcdef0123456789">swimble/libmvid_engine.dylib</component>
    <component id="model" sha256="0000000000000000000000000000000000000000000000000000000000000000" href="https://example.invalid/model.bin">swimble/model.bin</component>
    <permission>video</permission>
    <permission>capture</permission>
    <permission>video</permission>
    <service min="2">swimble.video</service>
    <service>swimble.ui</service>
    <update url="https://example.invalid/appcast.xml"/>
    <unknown-child/>
  </swimble>
</bundle>"#;

    #[test]
    fn parses_full_manifest() {
        let m = parse_manifest(FULL).unwrap();
        assert_eq!(m.bundle_version, "1.0.0");
        assert_eq!(m.name.as_deref(), Some("mvid"));
        assert_eq!(m.version.as_deref(), Some("0.9.1"));
        assert_eq!(m.plugins.len(), 3);
        assert_eq!(
            m.plugins[1],
            ManifestPlugin {
                os: "macos".into(),
                arch: "universal".into(),
                path: "libmvid_plugin.dylib".into()
            }
        );
        assert_eq!(m.plugins[2].path, "lib/libmvid_plugin.so");
        let b = m.swimble.unwrap();
        assert_eq!(b.abi, 1);
        assert_eq!(b.components.len(), 2);
        assert_eq!(b.components[0].id, "engine");
        assert_eq!(
            b.components[0].sha256,
            "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789"
        );
        assert_eq!(b.components[0].path, "swimble/libmvid_engine.dylib");
        assert_eq!(b.components[0].href, None);
        assert_eq!(b.components[1].os, "any");
        assert_eq!(b.components[1].arch, "any");
        assert_eq!(
            b.components[1].href.as_deref(),
            Some("https://example.invalid/model.bin")
        );
        assert_eq!(
            b.permissions,
            vec!["video".to_string(), "capture".to_string()]
        );
        assert_eq!(
            b.services,
            vec![
                ("swimble.video".to_string(), 2),
                ("swimble.ui".to_string(), 1)
            ]
        );
        assert_eq!(
            b.update_url.as_deref(),
            Some("https://example.invalid/appcast.xml")
        );
    }

    #[test]
    fn minimal_mumble_manifest() {
        let m = parse_manifest(
            r#"<bundle version="1.0.0"><assets><plugin os="macos" arch="x64">p.dylib</plugin></assets></bundle>"#,
        )
        .unwrap();
        assert_eq!(m.name, None);
        assert_eq!(m.version, None);
        assert_eq!(m.swimble, None);
        assert_eq!(m.plugins.len(), 1);
        // No assets at all is still a parseable manifest.
        assert!(parse_manifest(r#"<bundle version="1.0.0"/>"#)
            .unwrap()
            .plugins
            .is_empty());
    }

    fn assert_invalid(xml: &str, needle: &str) {
        match parse_manifest(xml) {
            Err(HostError::InvalidArgument(msg)) => {
                assert!(msg.contains(needle), "{needle:?} not in {msg:?}")
            }
            other => panic!("expected InvalidArgument for {xml}: {other:?}"),
        }
    }

    fn with_plugin(path: &str) -> String {
        format!(
            r#"<bundle version="1.0.0"><assets><plugin os="macos" arch="x64">{path}</plugin></assets></bundle>"#
        )
    }

    fn with_swimble(inner: &str) -> String {
        format!(r#"<bundle version="1.0.0"><swimble abi="1">{inner}</swimble></bundle>"#)
    }

    const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn rejects_malformed_manifests() {
        assert_invalid("", "manifest.xml");
        assert_invalid("<bundle version=\"1.0.0\">", "manifest.xml");
        assert_invalid("<plugins version=\"1.0.0\"/>", "expected <bundle>");
        assert_invalid("<bundle/>", "version");
        assert_invalid("<bundle version=\"2.0.0\"/>", "unsupported bundle version");
        assert_invalid(
            r#"<bundle version="1.0.0"><assets><plugin arch="x64">a.so</plugin></assets></bundle>"#,
            "os",
        );
        assert_invalid(
            r#"<bundle version="1.0.0"><assets><plugin os="linux">a.so</plugin></assets></bundle>"#,
            "arch",
        );
        for bad in [
            "../evil.dylib",
            "/abs.dylib",
            "C:\\x.dll",
            "a\\..\\..\\b.so",
            "",
            "  ",
            "./",
            "a/../../b",
        ] {
            assert_invalid(&with_plugin(bad), "unsafe path");
        }
        assert_invalid(r#"<bundle version="1.0.0"><swimble/></bundle>"#, "abi");
        assert_invalid(
            r#"<bundle version="1.0.0"><swimble abi="one"/></bundle>"#,
            "invalid <swimble abi",
        );
        assert_invalid(
            &with_swimble(r#"<component id="e" sha256="xyz">e.so</component>"#),
            "invalid sha256",
        );
        assert_invalid(
            &with_swimble(&format!(
                r#"<component id="e" sha256="{}">e.so</component>"#,
                &SHA[..63]
            )),
            "invalid sha256",
        );
        assert_invalid(
            &with_swimble(r#"<component sha256="00">e.so</component>"#),
            "id",
        );
        assert_invalid(
            &with_swimble(&format!(
                r#"<component id="e" sha256="{SHA}">a.so</component><component id="e" sha256="{SHA}">b.so</component>"#
            )),
            "duplicate component",
        );
        assert_invalid(
            &with_swimble(&format!(
                r#"<component id="e" sha256="{SHA}">../e.so</component>"#
            )),
            "unsafe path",
        );
        assert_invalid(
            &with_swimble(&format!(
                r#"<component id="e" sha256="{SHA}" href="file:///etc/passwd">e.so</component>"#
            )),
            "http(s)",
        );
        assert_invalid(
            &with_swimble("<permission> </permission>"),
            "empty <permission>",
        );
        assert_invalid(
            &with_swimble("<service min=\"x\">swimble.ui</service>"),
            "invalid min",
        );
        assert_invalid(
            &with_swimble("<service min=\"-1\">swimble.ui</service>"),
            "invalid min",
        );
        assert_invalid(&with_swimble("<service/>"), "empty <service>");
        let huge = format!(
            "<bundle version=\"1.0.0\"><!--{}--></bundle>",
            "x".repeat(MAX_MANIFEST_BYTES)
        );
        assert_invalid(&huge, "too large");
    }

    #[test]
    fn swimble_block_with_unknown_abi_still_parses() {
        let m = parse_manifest(
            r#"<bundle version="1.0.0"><swimble abi="7"><whatever/></swimble></bundle>"#,
        )
        .unwrap();
        assert_eq!(m.swimble.unwrap().abi, 7);
    }

    #[test]
    fn entity_expansion_and_dtd_do_not_explode() {
        let bomb = r#"<?xml version="1.0"?>
<!DOCTYPE bundle [
 <!ENTITY a "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa">
 <!ENTITY b "&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;">
 <!ENTITY c "&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;">
 <!ENTITY d "&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;">
 <!ENTITY e "&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;">
 <!ENTITY f "&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;">
]>
<bundle version="1.0.0"><name>&f;</name></bundle>"#;
        // Either rejected or bounded; must return promptly without panicking.
        let _ = parse_manifest(bomb);
        let deep = format!(
            "<bundle version=\"1.0.0\">{}{}</bundle>",
            "<x>".repeat(5000),
            "</x>".repeat(5000)
        );
        let _ = parse_manifest(&deep);
    }

    /// Fuzz-ish: every truncation and many byte mutations of a valid
    /// manifest either parse or fail with InvalidArgument; nothing panics.
    #[test]
    fn mutated_manifests_never_panic() {
        let base = FULL.as_bytes();
        let check = |bytes: &[u8]| {
            let Ok(text) = std::str::from_utf8(bytes) else {
                return;
            };
            match parse_manifest(text) {
                Ok(m) => {
                    for p in &m.plugins {
                        sanitize_rel_path(&p.path).expect("parsed paths are sane");
                    }
                }
                Err(HostError::InvalidArgument(_)) => {}
                Err(e) => panic!("unexpected error kind {e:?}"),
            }
        };
        for cut in 0..base.len() {
            check(&base[..cut]);
        }
        let mut state: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let alphabet = b"<>/=\"' .\\-:&;!?[]abcxyz019\0\n";
        for _ in 0..3000 {
            let mut m = base.to_vec();
            for _ in 0..(1 + next() % 4) {
                let i = (next() as usize) % m.len();
                match next() % 3 {
                    0 => m[i] = alphabet[(next() as usize) % alphabet.len()],
                    1 => {
                        m.remove(i);
                    }
                    _ => m.insert(i, alphabet[(next() as usize) % alphabet.len()]),
                }
            }
            check(&m);
        }
    }

    #[test]
    fn sanitizes_relative_paths() {
        assert_eq!(sanitize_rel_path("a/b.so").unwrap(), "a/b.so");
        assert_eq!(sanitize_rel_path("./a//b.so").unwrap(), "a/b.so");
        assert_eq!(sanitize_rel_path("a\\b.so").unwrap(), "a/b.so");
        assert_eq!(sanitize_rel_path("a/./b/").unwrap(), "a/b");
        for bad in [
            "",
            ".",
            "..",
            "../a",
            "a/../b",
            "/a",
            "\\a",
            "\\\\server\\share",
            "c:a",
            "C:/a",
            "a\0b",
        ] {
            assert!(sanitize_rel_path(bad).is_err(), "{bad:?}");
        }
    }

    fn m(plugins: &[(&str, &str)]) -> Manifest {
        Manifest {
            plugins: plugins
                .iter()
                .map(|(os, arch)| ManifestPlugin {
                    os: os.to_string(),
                    arch: arch.to_string(),
                    path: format!("{os}-{arch}"),
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn selects_universal_then_native_then_x86_64() {
        let all = m(&[
            ("macos", "x64"),
            ("macos", "arm64"),
            ("macos", "universal"),
            ("linux", "x64"),
        ]);
        assert_eq!(
            select_library(&all, "macos", "arm64").unwrap().path,
            "macos-universal"
        );
        let no_uni = m(&[("macos", "x64"), ("macos", "aarch64"), ("windows", "x64")]);
        assert_eq!(
            select_library(&no_uni, "macos", "arm64").unwrap().path,
            "macos-aarch64"
        );
        assert_eq!(
            select_library(&no_uni, "macos", "x86_64").unwrap().path,
            "macos-x64"
        );
        let intel = m(&[("macos", "amd64")]);
        assert_eq!(
            select_library(&intel, "macos", "arm64").unwrap().path,
            "macos-amd64"
        );
        assert!(select_library(&m(&[("macos", "arm64")]), "macos", "x86_64").is_none());
        assert!(select_library(&m(&[("windows", "x64")]), "macos", "x86_64").is_none());
        assert!(select_library(&Manifest::default(), "linux", "x86_64").is_none());
        assert_eq!(
            select_library(&all, "LINUX", "x86_64").unwrap().path,
            "linux-x64"
        );
        let parsed = parse_manifest(r#"<bundle version="1.0.0"><assets><plugin os="MacOS" arch="X64">a.dylib</plugin></assets></bundle>"#).unwrap();
        assert!(select_library(&parsed, "macos", "x86_64").is_some());
    }

    #[test]
    fn slug_and_version_sanitising() {
        assert_eq!(
            slugify("My Cool Plugin!").as_deref(),
            Some("my-cool-plugin")
        );
        assert_eq!(slugify("../../etc").as_deref(), Some("etc"));
        assert_eq!(slugify("éé"), None);
        assert_eq!(slugify(&"a".repeat(100)).unwrap().len(), 64);
        assert_eq!(
            sanitize_version("1.2.3-beta+4").as_deref(),
            Some("1.2.3-beta+4")
        );
        assert_eq!(sanitize_version("../1/2").as_deref(), Some("12"));
        assert_eq!(sanitize_version(".."), None);
        assert_eq!(sanitize_version(""), None);
    }

    // -- install ------------------------------------------------------------

    fn sha_hex(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// Write a zip with `(name, bytes)` entries.
    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let f = std::fs::File::create(path).unwrap();
        let mut z = zip::ZipWriter::new(f);
        for (name, bytes) in entries {
            if name.ends_with('/') {
                z.add_directory(*name, SimpleFileOptions::default())
                    .unwrap();
            } else {
                z.start_file(*name, SimpleFileOptions::default()).unwrap();
                z.write_all(bytes).unwrap();
            }
        }
        z.finish().unwrap();
    }

    fn manifest_xml(lib: &str, swimble: &str) -> String {
        format!(
            r#"<?xml version="1.0"?>
<bundle version="1.0.0">
  <assets>
    <plugin os="windows" arch="x64">plugin.dll</plugin>
    <plugin os="{}" arch="universal">{lib}</plugin>
  </assets>
  <name>Roundtrip Plugin</name>
  <version>1.4.2</version>
  {swimble}
</bundle>"#,
            native_os()
        )
    }

    fn leftovers(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .map(|rd| {
                rd.filter_map(Result::ok)
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| n.starts_with('.'))
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn bundle_install_roundtrip() {
        let _g = fake_lock();
        let lib = std::fs::read(build(
            "probe_plugin.c",
            "bundle_rt",
            &["WITH_SWIMBLE", "PLUGIN_NAME=\"Roundtrip\""],
        ))
        .unwrap();
        let engine = b"pretend engine bytes".to_vec();
        let lib_name = format!("libroundtrip.{LIB_EXT}");
        let block = format!(
            r#"<swimble abi="1">
                 <component id="engine" os="{os}" arch="universal" sha256="{sha}">swimble/libengine.bin</component>
                 <component id="other-os" os="windows" arch="x64" sha256="{SHA}">swimble/engine.dll</component>
                 <component id="lazy" sha256="{SHA}" href="https://example.invalid/lazy.bin">swimble/lazy.bin</component>
                 <permission>video</permission>
                 <service min="1">swimble.ui</service>
                 <update url="https://example.invalid/u"/>
               </swimble>"#,
            os = native_os(),
            sha = sha_hex(&engine).to_uppercase(),
        );
        let xml = manifest_xml(&lib_name, &block);
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("roundtrip.mumble_plugin");
        write_zip(
            &src,
            &[
                ("manifest.xml", xml.as_bytes()),
                (&lib_name, &lib),
                ("swimble/", b""),
                ("swimble/libengine.bin", &engine),
                ("res/icon.png", b"png"),
            ],
        );
        let plugins = work.path().join("Plugins");
        let inst = install(&src, &plugins).unwrap();
        let dir = plugins.join("roundtrip-plugin").join("1.4.2");
        assert_eq!(inst.dir, dir);
        assert!(dir.join(&lib_name).is_file());
        assert_eq!(
            std::fs::read(dir.join("swimble/libengine.bin")).unwrap(),
            engine
        );
        assert_eq!(std::fs::read(dir.join("res/icon.png")).unwrap(), b"png");
        assert!(dir.join("manifest.xml").is_file());
        assert!(leftovers(&plugins).is_empty(), "{:?}", leftovers(&plugins));

        let r = &inst.record;
        assert_eq!(r.path, dir.join(&lib_name));
        assert_eq!(r.lib_sha256.as_deref(), Some(sha_hex(&lib).as_str()));
        assert_eq!(r.trusted_sha256, None);
        assert!(!r.enabled);
        assert!(!r.is_trusted());
        assert_eq!(r.name.as_deref(), Some("Roundtrip"));
        // The manifest version wins over the probed one (2.3.4), matching
        // the directory and bundle_version.
        assert_eq!(r.version.as_deref(), Some("1.4.2"));
        assert_eq!(r.author.as_deref(), Some("Fixture Author"));
        assert_eq!(r.description.as_deref(), Some("A fixture."));
        assert_eq!(r.bundle_slug.as_deref(), Some("roundtrip-plugin"));
        assert_eq!(r.bundle_version.as_deref(), Some("1.4.2"));
        assert_eq!(r.install_dir.as_deref(), Some(dir.as_path()));
        assert_eq!(r.bundle_dir().as_deref(), Some(dir.as_path()));
        assert_eq!(r.requested_caps, vec!["video".to_string()]);
        assert_eq!(r.services, vec![("swimble.ui".to_string(), 1)]);
        assert_eq!(r.update_url.as_deref(), Some("https://example.invalid/u"));
        assert!(!r.key.is_empty());
        assert_eq!(
            inst.manifest.as_ref().unwrap().name.as_deref(),
            Some("Roundtrip Plugin")
        );

        // The installed library opens and resolves from its final path.
        let opened = crate::plugin_host::loader::open(&r.path).unwrap();
        assert_eq!(
            crate::plugin_host::loader::classify(&opened).unwrap().0,
            crate::plugin_host::loader::PluginKind::Extension
        );

        // Reinstalling the same version replaces the directory cleanly.
        write_zip(
            &src,
            &[
                ("manifest.xml", xml.as_bytes()),
                (&lib_name, &lib),
                ("swimble/libengine.bin", &engine),
                ("res/icon2.png", b"png2"),
            ],
        );
        let again = install(&src, &plugins).unwrap();
        assert_eq!(again.dir, dir);
        assert!(!dir.join("res/icon.png").exists());
        assert!(dir.join("res/icon2.png").is_file());
        assert!(leftovers(&plugins).is_empty(), "{:?}", leftovers(&plugins));
    }

    fn installs_nothing(plugins: &Path) {
        let names: Vec<_> = std::fs::read_dir(plugins)
            .map(|rd| rd.filter_map(Result::ok).map(|e| e.file_name()).collect())
            .unwrap_or_default();
        assert!(names.is_empty(), "left behind: {names:?}");
    }

    #[test]
    fn component_hash_mismatch_installs_nothing() {
        let _g = fake_lock();
        let lib = std::fs::read(build("probe_plugin.c", "probe12", &["API_MINOR=2"])).unwrap();
        let lib_name = format!("libp.{LIB_EXT}");
        let block = format!(
            r#"<swimble abi="1"><component id="engine" sha256="{SHA}">engine.bin</component></swimble>"#
        );
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("bad.mumble_plugin");
        write_zip(
            &src,
            &[
                ("manifest.xml", manifest_xml(&lib_name, &block).as_bytes()),
                (&lib_name, &lib),
                ("engine.bin", b"tampered"),
            ],
        );
        let plugins = work.path().join("Plugins");
        match install(&src, &plugins) {
            Err(HostError::Denied(msg)) => assert!(msg.contains("engine"), "{msg}"),
            other => panic!("{other:?}"),
        }
        installs_nothing(&plugins);
    }

    #[test]
    fn missing_component_for_this_platform_is_an_error() {
        let _g = fake_lock();
        let lib = std::fs::read(build("probe_plugin.c", "probe12", &["API_MINOR=2"])).unwrap();
        let lib_name = format!("libp.{LIB_EXT}");
        let block = format!(
            r#"<swimble abi="1"><component id="engine" os="{}" arch="{}" sha256="{SHA}">engine.bin</component></swimble>"#,
            native_os(),
            native_arch()
        );
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("missing.mumble_plugin");
        write_zip(
            &src,
            &[
                ("manifest.xml", manifest_xml(&lib_name, &block).as_bytes()),
                (&lib_name, &lib),
            ],
        );
        let plugins = work.path().join("Plugins");
        match install(&src, &plugins) {
            Err(HostError::InvalidArgument(msg)) => assert!(msg.contains("missing"), "{msg}"),
            other => panic!("{other:?}"),
        }
        installs_nothing(&plugins);

        // An unknown <swimble abi> is ignored entirely (Mumble part installs).
        let block = format!(
            r#"<swimble abi="9"><component id="engine" sha256="{SHA}">engine.bin</component><permission>video</permission></swimble>"#
        );
        write_zip(
            &src,
            &[
                ("manifest.xml", manifest_xml(&lib_name, &block).as_bytes()),
                (&lib_name, &lib),
            ],
        );
        let inst = install(&src, &plugins).unwrap();
        assert!(inst.record.requested_caps.is_empty());
    }

    #[test]
    fn rejects_zip_slip_and_symlinks() {
        let _g = fake_lock();
        let lib = std::fs::read(build("probe_plugin.c", "probe12", &["API_MINOR=2"])).unwrap();
        let lib_name = format!("libp.{LIB_EXT}");
        let xml = manifest_xml(&lib_name, "");
        for evil in [
            "../evil.txt",
            "/tmp/swimble-evil.txt",
            "a/../../evil.txt",
            "..\\evil.txt",
        ] {
            let work = tempfile::tempdir().unwrap();
            let src = work.path().join("slip.mumble_plugin");
            write_zip(
                &src,
                &[
                    ("manifest.xml", xml.as_bytes()),
                    (&lib_name, &lib),
                    (evil, b"pwned"),
                ],
            );
            let plugins = work.path().join("sub").join("Plugins");
            match install(&src, &plugins) {
                Err(HostError::InvalidArgument(msg)) => {
                    assert!(msg.contains("unsafe path"), "{evil}: {msg}")
                }
                other => panic!("{evil}: {other:?}"),
            }
            assert!(!work.path().join("sub/evil.txt").exists());
            assert!(!work.path().join("evil.txt").exists());
            installs_nothing(&plugins);
        }
        // Symlink entry.
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("link.mumble_plugin");
        {
            let f = std::fs::File::create(&src).unwrap();
            let mut z = zip::ZipWriter::new(f);
            z.start_file("manifest.xml", SimpleFileOptions::default())
                .unwrap();
            z.write_all(xml.as_bytes()).unwrap();
            z.start_file(lib_name.as_str(), SimpleFileOptions::default())
                .unwrap();
            z.write_all(&lib).unwrap();
            z.add_symlink("passwd", "/etc/passwd", SimpleFileOptions::default())
                .unwrap();
            z.finish().unwrap();
        }
        let plugins = work.path().join("Plugins");
        match install(&src, &plugins) {
            Err(HostError::InvalidArgument(msg)) => assert!(msg.contains("symlink"), "{msg}"),
            other => panic!("{other:?}"),
        }
        installs_nothing(&plugins);
    }

    #[test]
    fn extraction_size_cap_counts_real_bytes() {
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("big.zip");
        let big = vec![0u8; 100_000]; // compresses to almost nothing
        write_zip(&src, &[("a.bin", &big), ("b.bin", &big)]);
        let dest = work.path().join("out");
        std::fs::create_dir_all(&dest).unwrap();
        assert!(matches!(
            extract_zip(&src, &dest, 150_000),
            Err(HostError::TooLarge)
        ));
        let dest2 = work.path().join("out2");
        std::fs::create_dir_all(&dest2).unwrap();
        assert_eq!(
            extract_zip(&src, &dest2, 200_000).unwrap(),
            vec!["a.bin", "b.bin"]
        );
    }

    #[test]
    fn bundle_errors() {
        let _g = fake_lock();
        let lib = std::fs::read(build("probe_plugin.c", "probe12", &["API_MINOR=2"])).unwrap();
        let lib_name = format!("libp.{LIB_EXT}");
        let work = tempfile::tempdir().unwrap();
        let plugins = work.path().join("Plugins");
        let src = work.path().join("x.mumble_plugin");

        // No library for this platform.
        let only_windows = r#"<bundle version="1.0.0"><assets><plugin os="windows" arch="x64">p.dll</plugin></assets></bundle>"#;
        write_zip(
            &src,
            &[("manifest.xml", only_windows.as_bytes()), ("p.dll", b"MZ")],
        );
        match install(&src, &plugins) {
            Err(HostError::NotFound(msg)) => assert!(msg.contains("windows/x64"), "{msg}"),
            other => panic!("{other:?}"),
        }
        // Manifest names a file that is not in the zip.
        write_zip(
            &src,
            &[("manifest.xml", manifest_xml("absent.so", "").as_bytes())],
        );
        assert!(matches!(
            install(&src, &plugins),
            Err(HostError::InvalidArgument(_))
        ));
        // Broken manifest.
        write_zip(&src, &[("manifest.xml", b"<bundle"), (&lib_name, &lib)]);
        assert!(matches!(
            install(&src, &plugins),
            Err(HostError::InvalidArgument(_))
        ));
        // Library that is not a plugin.
        let not_plugin = std::fs::read(build(
            "probe_plugin.c",
            "probe_norelease",
            &["OMIT_RELEASE"],
        ))
        .unwrap();
        write_zip(
            &src,
            &[
                ("manifest.xml", manifest_xml(&lib_name, "").as_bytes()),
                (&lib_name, &not_plugin),
            ],
        );
        assert!(matches!(install(&src, &plugins), Err(HostError::Load(_))));
        // No manifest, two libraries.
        write_zip(
            &src,
            &[(&lib_name, &lib), (&format!("libq.{LIB_EXT}"), &lib)],
        );
        assert!(matches!(
            install(&src, &plugins),
            Err(HostError::InvalidArgument(_))
        ));
        // Corrupt zip.
        std::fs::write(&src, b"PK\x03\x04garbage").unwrap();
        assert!(matches!(
            install(&src, &plugins),
            Err(HostError::InvalidArgument(_))
        ));
        // Missing source / directory source.
        assert!(matches!(
            install(&work.path().join("nope"), &plugins),
            Err(HostError::Io(_))
        ));
        assert!(matches!(
            install(work.path(), &plugins),
            Err(HostError::InvalidArgument(_))
        ));
        installs_nothing(&plugins);
    }

    #[test]
    fn bundle_without_manifest_uses_its_single_library() {
        let _g = fake_lock();
        let lib = std::fs::read(build("probe_plugin.c", "probe12", &["API_MINOR=2"])).unwrap();
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join("nomanifest.mumble_plugin");
        write_zip(
            &src,
            &[(&format!("bin/libsolo.{LIB_EXT}"), &lib), ("README", b"hi")],
        );
        let plugins = work.path().join("Plugins");
        let inst = install(&src, &plugins).unwrap();
        assert!(inst.manifest.is_none());
        assert_eq!(inst.dir, plugins.join("solo").join("2.3.4"));
        assert_eq!(
            inst.record.path,
            inst.dir.join(format!("bin/libsolo.{LIB_EXT}"))
        );
        assert_eq!(inst.record.bundle_slug.as_deref(), Some("solo"));
    }

    #[test]
    fn colliding_slugs_never_replace_another_plugin() {
        let _g = fake_lock();
        let work = tempfile::tempdir().unwrap();
        let plugins = work.path().join("Plugins");
        // `foo` and `libfoo` both slugify to "foo"; neither has a version.
        let legacy = build("legacy_plugin.cpp", "legacy_collide", &[]);
        let a = work.path().join(format!("foo.{LIB_EXT}"));
        let srcdir = work.path().join("other");
        std::fs::create_dir(&srcdir).unwrap();
        let b = srcdir.join(format!("libfoo.{LIB_EXT}"));
        std::fs::copy(&legacy, &a).unwrap();
        std::fs::copy(&legacy, &b).unwrap();

        let ia = install(&a, &plugins).unwrap();
        assert_eq!(ia.dir, plugins.join("foo").join("0.0.0"));
        let ib = install(&b, &plugins).unwrap();
        assert_eq!(ib.dir, plugins.join("foo-2").join("0.0.0"));
        assert!(ia.record.path.is_file(), "first plugin survives");
        assert!(ib.record.path.is_file());
        assert_ne!(ia.record.path, ib.record.path);

        // Reinstalling either replaces only its own directory.
        let ia2 = install(&a, &plugins).unwrap();
        assert_eq!(ia2.dir, ia.dir);
        let ib2 = install(&b, &plugins).unwrap();
        assert_eq!(ib2.dir, ib.dir);
        assert!(ia.record.path.is_file() && ib.record.path.is_file());

        // Bundles whose names slugify alike ("My Plugin" / "my_plugin").
        let lib = std::fs::read(build("probe_plugin.c", "probe_collide", &[])).unwrap();
        let lib_name = format!("libmine.{LIB_EXT}");
        let mk = |name: &str, file: &str| {
            let xml = format!(
                r#"<bundle version="1.0.0"><assets><plugin os="{}" arch="universal">{lib_name}</plugin></assets><name>{name}</name><version>1.0.0</version></bundle>"#,
                native_os()
            );
            let src = work.path().join(file);
            write_zip(&src, &[("manifest.xml", xml.as_bytes()), (&lib_name, &lib)]);
            src
        };
        let x = install(&mk("My Plugin", "x.mumble_plugin"), &plugins).unwrap();
        let y = install(&mk("my_plugin", "y.mumble_plugin"), &plugins).unwrap();
        assert_eq!(x.dir, plugins.join("my-plugin").join("1.0.0"));
        assert_eq!(y.dir, plugins.join("my-plugin-2").join("1.0.0"));
        assert!(x.record.path.is_file() && y.record.path.is_file());
        // An update of "My Plugin" stays in its slug.
        let x2 = install(&mk("My Plugin", "x2.mumble_plugin"), &plugins).unwrap();
        assert_eq!(x2.dir, x.dir);

        // An unidentified directory in the way is never deleted.
        let stray = plugins.join("stray").join("0.0.0");
        std::fs::create_dir_all(&stray).unwrap();
        std::fs::write(stray.join("keep.txt"), b"x").unwrap();
        let s = work.path().join(format!("stray.{LIB_EXT}"));
        std::fs::copy(&legacy, &s).unwrap();
        let is = install(&s, &plugins).unwrap();
        assert_eq!(is.dir, plugins.join("stray-2").join("0.0.0"));
        assert!(stray.join("keep.txt").is_file());
        assert!(leftovers(&plugins).is_empty(), "{:?}", leftovers(&plugins));
    }

    #[test]
    fn plain_library_install() {
        let _g = fake_lock();
        let built = build("probe_plugin.c", "plain_lib", &["PLUGIN_NAME=\"Plain\""]);
        let work = tempfile::tempdir().unwrap();
        let src = work.path().join(format!("libplain_thing.{LIB_EXT}"));
        std::fs::copy(&built, &src).unwrap();
        let plugins = work.path().join("Plugins");
        let inst = install(&src, &plugins).unwrap();
        let dir = plugins.join("plain-thing").join("2.3.4");
        assert_eq!(inst.dir, dir);
        assert_eq!(
            inst.record.path,
            dir.join(format!("libplain_thing.{LIB_EXT}"))
        );
        assert_eq!(inst.record.name.as_deref(), Some("Plain"));
        assert_eq!(inst.record.bundle_slug, None);
        assert_eq!(inst.record.install_dir, None);
        assert_eq!(
            inst.record.lib_sha256,
            Some(records::sha256_file(&src).unwrap())
        );
        assert!(src.is_file(), "source is copied, not moved");
        assert!(leftovers(&plugins).is_empty());

        // Legacy plugins install the same way.
        let legacy = build("legacy_plugin.cpp", "legacy_plain", &[]);
        let inst = install(&legacy, &plugins).unwrap();
        assert_eq!(inst.record.name.as_deref(), Some("Legacy Fixture \u{e9}"));
        assert_eq!(inst.dir, plugins.join("legacy-plain").join("0.0.0"));

        // Garbage is rejected before anything is copied.
        let junk = work.path().join("junk.dylib");
        std::fs::write(&junk, b"definitely not a library").unwrap();
        let plugins2 = work.path().join("Plugins2");
        assert!(matches!(install(&junk, &plugins2), Err(HostError::Load(_))));
        installs_nothing(&plugins2);
    }

    #[test]
    fn scans_library_folders_non_recursively() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let lib = format!("liba.{LIB_EXT}");
        std::fs::write(a.path().join(&lib), b"x").unwrap();
        std::fs::write(a.path().join("notes.txt"), b"x").unwrap();
        std::fs::create_dir(a.path().join("sub")).unwrap();
        std::fs::write(
            a.path().join("sub").join(format!("libdeep.{LIB_EXT}")),
            b"x",
        )
        .unwrap();
        std::fs::create_dir(a.path().join(format!("dir.{LIB_EXT}"))).unwrap();
        std::os::unix::fs::symlink(
            a.path().join(&lib),
            b.path().join(format!("liblink.{LIB_EXT}")),
        )
        .unwrap();
        std::fs::write(b.path().join(format!("libb.{LIB_EXT}")), b"x").unwrap();
        let found = scan_dirs(&[
            a.path().to_path_buf(),
            PathBuf::from("/definitely/missing/dir"),
            b.path().to_path_buf(),
        ]);
        assert_eq!(
            found,
            vec![
                a.path().join(&lib),
                b.path().join(format!("libb.{LIB_EXT}"))
            ]
        );
        // The real scan never fails, whatever exists on this machine.
        let _ = scan_mumble_plugin_dirs();
        assert!(!mumble_plugin_dirs().is_empty());
    }
}
